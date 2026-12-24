//! Stream passwords. They live in the OS keychain. Without one, the user picks what happens:
//! "Don't save" keeps it in memory until the app quits, "Store in a local file" keeps an
//! obfuscated copy in the database. Nothing falls back silently. Without a stored password, the
//! user is asked for it at encoder start.
//!
//! A password goes in through [`Secrets::store`] and only comes out through
//! [`Secrets::resolve`], in the stream task. Every call can block on the keychain, which may
//! show its unlock prompt, so none of them run on the main thread or an async worker.

use std::collections::HashMap;
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use secrecy::zeroize::{Zeroize, Zeroizing};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_db::{Connection, Writer};

use crate::logging;

/// `true` once the user opted in to the local file, `false` once they picked "Don't save".
/// Unset until they're asked.
const FILE_FALLBACK_SETTING: &str = "secrets.fileFallback";

const MAX_REF_LENGTH: usize = 128;
const MAX_PASSWORD_BYTES: usize = 1024;
const OBFUSCATION_KEY: &[u8] = b"\x5aStreamline\xa5\x3c\xc3\x96\x69";

/// The user's answer when there's no keychain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SecretFallback {
    /// "Don't save": keep the password in memory only, and ask at encoder start once it is gone.
    AskAtStart,
    /// "Store in a local file": an obfuscated copy that anyone with access to this account can
    /// read.
    LocalFile,
}

/// Where [`Secrets::store`] put the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SecretStorage {
    Keychain,
    LocalFile,
    /// Until the app quits. After that, the user is asked again at encoder start.
    Memory,
    /// The keychain is locked or refused access. The password is kept in memory until the app
    /// quits, which the user did not choose, so the user is told.
    KeychainLocked,
}

/// Never holds a password.
#[derive(Debug, PartialEq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum SecretError {
    /// Nothing was stored. Ask the user what to do, pass the answer to
    /// [`Secrets::choose_fallback`] and store again.
    #[error("there is no keychain and no fallback was chosen")]
    NoKeychain,
    #[error("{0}")]
    Invalid(String),
    #[error("the keychain failed: {0}")]
    Keychain(String),
    #[error("the database failed: {0}")]
    Db(String),
}

/// How a keychain call failed. Never holds a password.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum KeychainError {
    /// There's no keychain on this system, or it doesn't work.
    #[error("there is no keychain")]
    Unavailable,
    /// The keychain is locked, or the user denied access.
    #[error("the keychain is locked")]
    Locked,
    #[error("no password is stored")]
    NoEntry,
    #[error("{0}")]
    Failed(String),
}

/// The OS keychain, or a stand-in in tests.
pub trait Keychain: Send + Sync {
    fn set(&self, secret_ref: &str, password: &SecretString) -> Result<(), KeychainError>;
    fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError>;
    fn delete(&self, secret_ref: &str) -> Result<(), KeychainError>;
}

/// The OS keychain through `keyring`: Keychain Services on macOS, the Credential Manager on
/// Windows and the Secret Service on Linux. Each password is an entry under `service`, with the
/// secret ref as the user name.
pub struct OsKeychain {
    service: String,
}

impl OsKeychain {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, secret_ref: &str) -> Result<keyring::Entry, KeychainError> {
        keyring::Entry::new(&self.service, secret_ref).map_err(keychain_error)
    }
}

impl Keychain for OsKeychain {
    fn set(&self, secret_ref: &str, password: &SecretString) -> Result<(), KeychainError> {
        self.entry(secret_ref)?
            .set_password(password.expose_secret())
            .map_err(keychain_error)
    }

    fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError> {
        self.entry(secret_ref)?
            .get_password()
            .map(SecretString::from)
            .map_err(keychain_error)
    }

    fn delete(&self, secret_ref: &str) -> Result<(), KeychainError> {
        self.entry(secret_ref)?
            .delete_credential()
            .map_err(keychain_error)
    }
}

fn keychain_error(err: keyring::Error) -> KeychainError {
    match err {
        keyring::Error::NoEntry => KeychainError::NoEntry,
        keyring::Error::NoDefaultStore => KeychainError::Unavailable,
        // A denied prompt on macOS and most Windows errors come back as platform failures.
        // Asking at encoder start is the safe answer to both.
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_) => {
            KeychainError::Locked
        }
        // These two carry the stored bytes.
        keyring::Error::BadEncoding(mut bytes) | keyring::Error::BadDataFormat(mut bytes, _) => {
            bytes.zeroize();
            KeychainError::Failed("the stored password is unreadable".to_owned())
        }
        other => KeychainError::Failed(other.to_string()),
    }
}

/// Where the passwords live. One per app, shared by the commands and the stream tasks.
pub struct Secrets {
    keychain: Box<dyn Keychain>,
    db_writer: Arc<Writer>,
    db_reader: Mutex<Connection>,
    fallback: Mutex<Option<SecretFallback>>,
    in_memory: Mutex<HashMap<String, InMemoryPassword>>,
}

/// A password that is gone when the app quits.
struct InMemoryPassword {
    password: SecretString,
    /// The user entered it at an encoder start, which asks again once the server refuses it.
    entered_at_start: bool,
}

impl Secrets {
    /// Loads the user's fallback choice. `db_reader` is a connection of its own; writes go
    /// through `db_writer`.
    pub fn open(
        keychain: Box<dyn Keychain>,
        db_writer: Arc<Writer>,
        db_reader: Connection,
    ) -> Result<Self, SecretError> {
        let fallback =
            match streamline_db::settings::get(&db_reader, FILE_FALLBACK_SETTING)?.as_deref() {
                Some("true") => Some(SecretFallback::LocalFile),
                Some("false") => Some(SecretFallback::AskAtStart),
                _ => None,
            };
        Ok(Self {
            keychain,
            db_writer,
            db_reader: Mutex::new(db_reader),
            fallback: Mutex::new(fallback),
            in_memory: Mutex::new(HashMap::new()),
        })
    }

    /// Stores the password in the keychain. Without one, it goes where the user's fallback
    /// choice says, and before they chose, nothing is stored. A locked keychain keeps it in
    /// memory and removes the older local file copy, so the user is asked again at the next
    /// start. The keychain's own copy stays: deleting from a locked keychain would show its
    /// unlock prompt again, right after the user dismissed it. The caller tells the user, as
    /// [`SecretStorage::KeychainLocked`] says.
    pub fn store(
        &self,
        secret_ref: &str,
        password: SecretString,
    ) -> Result<SecretStorage, SecretError> {
        validate_ref(secret_ref)?;
        validate_password(&password)?;
        logging::register_secret(&password);
        match self.keychain.set(secret_ref, &password) {
            Ok(()) => {
                lock(&self.in_memory).remove(secret_ref);
                self.remove_old_file_copy(secret_ref);
                Ok(SecretStorage::Keychain)
            }
            Err(KeychainError::Locked) => {
                tracing::warn!(
                    secret_ref,
                    "the keychain is locked, keeping the password in memory"
                );
                self.keep_in_memory(secret_ref, password);
                self.remove_old_file_copy(secret_ref);
                Ok(SecretStorage::KeychainLocked)
            }
            Err(KeychainError::Unavailable) => match self.fallback() {
                None => Err(SecretError::NoKeychain),
                Some(SecretFallback::AskAtStart) => Ok(self.keep_in_memory(secret_ref, password)),
                Some(SecretFallback::LocalFile) => self.store_in_file(secret_ref, &password),
            },
            Err(err) => Err(SecretError::Keychain(err.to_string())),
        }
    }

    /// For a password that couldn't be stored: keeps it in memory until the app quits, and
    /// removes the copies stored before, so the old password doesn't come back after a restart.
    /// A copy that can't be removed is logged and stays. In memory the new password still wins.
    pub fn keep_in_memory_only(
        &self,
        secret_ref: &str,
        password: SecretString,
    ) -> Result<(), SecretError> {
        validate_ref(secret_ref)?;
        validate_password(&password)?;
        logging::register_secret(&password);
        self.keep_in_memory(secret_ref, password);
        match self.keychain.delete(secret_ref) {
            Ok(()) | Err(KeychainError::NoEntry | KeychainError::Unavailable) => {}
            Err(err) => tracing::warn!(secret_ref, %err, "cannot remove the old keychain copy"),
        }
        self.remove_old_file_copy(secret_ref);
        Ok(())
    }

    /// Remembers a password the user entered at an encoder start until the app quits. The copies
    /// stored before stay, as reaching for them could show the unlock prompt of the keychain.
    pub fn remember(&self, secret_ref: &str, password: SecretString) {
        let remembered = InMemoryPassword {
            password,
            entered_at_start: true,
        };
        lock(&self.in_memory).insert(secret_ref.to_owned(), remembered);
    }

    /// Forgets the password of [`Secrets::remember`], which the server refused, so the next start
    /// asks for it again. A password the user saved stays: they change it where they saved it.
    pub fn forget_refused(&self, secret_ref: &str) {
        lock(&self.in_memory)
            .retain(|kept_ref, kept| kept_ref != secret_ref || !kept.entered_at_start);
    }

    /// Saves the user's answer to "there's no keychain". Only `LocalFile` lets a password into
    /// the database, and "Don't save" removes the rows already there.
    pub fn choose_fallback(&self, fallback: SecretFallback) -> Result<(), SecretError> {
        self.write(move |conn| match fallback {
            SecretFallback::AskAtStart => {
                streamline_db::settings::set(conn, FILE_FALLBACK_SETTING, "false")?;
                streamline_db::secrets::clear(conn)
            }
            SecretFallback::LocalFile => {
                streamline_db::settings::set(conn, FILE_FALLBACK_SETTING, "true")
            }
        })?;
        *lock(&self.fallback) = Some(fallback);
        Ok(())
    }

    /// The password for `secret_ref`. `None` means the user is asked for it at encoder start:
    /// nothing is stored, the keychain is locked, or there's no keychain and no local file. What
    /// they enter goes to the stream, and only comes here for [`Secrets::remember`]. Only the stream
    /// task calls this.
    ///
    /// A password kept in memory doesn't replace an older copy by itself. A password kept by
    /// [`Secrets::keep_in_memory_only`] removes the older keychain and file copies, and one kept
    /// because the keychain is locked removes the older file copy only. A copy that stays comes
    /// back after a restart: when it's wrong, the server refuses it and the user is asked.
    pub fn resolve(&self, secret_ref: &str) -> Option<SecretString> {
        let in_memory = lock(&self.in_memory)
            .get(secret_ref)
            .map(|kept| kept.password.clone());
        let password = match in_memory {
            Some(password) => password,
            None => match self.keychain.get(secret_ref) {
                Ok(password) => password,
                Err(err) => {
                    if err != KeychainError::NoEntry {
                        tracing::warn!(secret_ref, %err, "cannot read the password from the keychain");
                    }
                    self.read_from_file(secret_ref)?
                }
            },
        };
        logging::register_secret(&password);
        Some(password)
    }

    /// Removes the password from everywhere it may be stored.
    pub fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        validate_ref(secret_ref)?;
        lock(&self.in_memory).remove(secret_ref);
        self.delete_from_file(secret_ref)?;
        match self.keychain.delete(secret_ref) {
            Ok(()) | Err(KeychainError::NoEntry | KeychainError::Unavailable) => Ok(()),
            Err(err) => Err(SecretError::Keychain(err.to_string())),
        }
    }

    fn fallback(&self) -> Option<SecretFallback> {
        *lock(&self.fallback)
    }

    fn remove_old_file_copy(&self, secret_ref: &str) {
        if let Err(err) = self.delete_from_file(secret_ref) {
            tracing::warn!(secret_ref, %err, "cannot remove the old local file copy");
        }
    }

    fn keep_in_memory(&self, secret_ref: &str, password: SecretString) -> SecretStorage {
        let kept = InMemoryPassword {
            password,
            entered_at_start: false,
        };
        lock(&self.in_memory).insert(secret_ref.to_owned(), kept);
        SecretStorage::Memory
    }

    fn store_in_file(
        &self,
        secret_ref: &str,
        password: &SecretString,
    ) -> Result<SecretStorage, SecretError> {
        let blob = obfuscate(password.expose_secret().as_bytes());
        let now = now_millis();
        let stored_ref = secret_ref.to_owned();
        self.write(move |conn| streamline_db::secrets::set(conn, &stored_ref, &blob, now))?;
        lock(&self.in_memory).remove(secret_ref);
        Ok(SecretStorage::LocalFile)
    }

    fn read_from_file(&self, secret_ref: &str) -> Option<SecretString> {
        if self.fallback() != Some(SecretFallback::LocalFile) {
            return None;
        }
        let blob = streamline_db::secrets::get(&lock(&self.db_reader), secret_ref)
            .inspect_err(|err| tracing::warn!(secret_ref, %err, "cannot read the local file"))
            .ok()?
            .map(Zeroizing::new)?;
        match String::from_utf8(mem::take(&mut *obfuscate(&blob))) {
            Ok(password) => Some(SecretString::from(password)),
            Err(err) => {
                err.into_bytes().zeroize();
                tracing::warn!(secret_ref, "the local file holds an unreadable password");
                None
            }
        }
    }

    fn delete_from_file(&self, secret_ref: &str) -> Result<(), SecretError> {
        let secret_ref = secret_ref.to_owned();
        self.write(move |conn| streamline_db::secrets::delete(conn, &secret_ref))
    }

    /// Waits until the writer committed the write.
    fn write(
        &self,
        write: impl FnOnce(&Connection) -> Result<(), streamline_db::Error> + Send + 'static,
    ) -> Result<(), SecretError> {
        let committed = self.db_writer.write(write)?;
        committed
            .blocking_recv()
            .map_err(|_| streamline_db::Error::WriterStopped)??;
        Ok(())
    }
}

impl From<streamline_db::Error> for SecretError {
    fn from(err: streamline_db::Error) -> Self {
        SecretError::Db(err.to_string())
    }
}

/// XOR with a fixed key, so the same call hides and reveals. Not encryption: anyone with
/// access to this account can undo it. It keeps the password out of plain sight in the
/// database file, and the user opted in knowing that. With the key in the binary, the blob is as
/// good as the password, so it's zeroized too.
fn obfuscate(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(
        bytes
            .iter()
            .zip(OBFUSCATION_KEY.iter().cycle())
            .map(|(byte, key)| byte ^ key)
            .collect(),
    )
}

/// Whether `secret_ref` can name a secret.
pub fn validate_ref(secret_ref: &str) -> Result<(), SecretError> {
    let valid = (1..=MAX_REF_LENGTH).contains(&secret_ref.len())
        && secret_ref
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ":._-".contains(character));
    if valid {
        Ok(())
    } else {
        Err(SecretError::Invalid(format!(
            "a secret ref is 1 to {MAX_REF_LENGTH} letters, digits, `:`, `.`, `_` or `-`"
        )))
    }
}

/// Whether `password` can be stored, or used for a stream.
pub fn validate_password(password: &SecretString) -> Result<(), SecretError> {
    match password.expose_secret().len() {
        0 => Err(SecretError::Invalid("the password is empty".to_owned())),
        length if length > MAX_PASSWORD_BYTES => Err(SecretError::Invalid(format!(
            "the password is longer than {MAX_PASSWORD_BYTES} bytes"
        ))),
        _ => Ok(()),
    }
}

fn now_millis() -> i64 {
    let since_unix_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since_unix_epoch.as_millis() as i64
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;
    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum KeychainState {
        Working,
        Unavailable,
        Locked,
        /// Reads and deletes work, writes are refused, as after a denied prompt on Windows.
        WriteLocked,
    }

    /// An in-memory keychain the test can lock or take away.
    #[derive(Clone)]
    struct TestKeychain {
        state: Arc<Mutex<KeychainState>>,
        entries: Arc<Mutex<HashMap<String, SecretString>>>,
        deletes: Arc<Mutex<u32>>,
    }

    impl TestKeychain {
        fn new(state: KeychainState) -> Self {
            Self {
                state: Arc::new(Mutex::new(state)),
                entries: Arc::default(),
                deletes: Arc::default(),
            }
        }

        fn set_state(&self, state: KeychainState) {
            *lock(&self.state) = state;
        }

        fn stored(&self, secret_ref: &str) -> Option<String> {
            lock(&self.entries)
                .get(secret_ref)
                .map(|password| password.expose_secret().to_owned())
        }

        /// How often the keychain was asked to delete an entry, which may show an unlock prompt.
        fn delete_calls(&self) -> u32 {
            *lock(&self.deletes)
        }

        fn usable(&self) -> Result<(), KeychainError> {
            match *lock(&self.state) {
                KeychainState::Working | KeychainState::WriteLocked => Ok(()),
                KeychainState::Unavailable => Err(KeychainError::Unavailable),
                KeychainState::Locked => Err(KeychainError::Locked),
            }
        }
    }

    impl Keychain for TestKeychain {
        fn set(&self, secret_ref: &str, password: &SecretString) -> Result<(), KeychainError> {
            self.usable()?;
            if *lock(&self.state) == KeychainState::WriteLocked {
                return Err(KeychainError::Locked);
            }
            lock(&self.entries).insert(secret_ref.to_owned(), password.clone());
            Ok(())
        }

        fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError> {
            self.usable()?;
            lock(&self.entries)
                .get(secret_ref)
                .cloned()
                .ok_or(KeychainError::NoEntry)
        }

        fn delete(&self, secret_ref: &str) -> Result<(), KeychainError> {
            *lock(&self.deletes) += 1;
            self.usable()?;
            lock(&self.entries)
                .remove(secret_ref)
                .map(drop)
                .ok_or(KeychainError::NoEntry)
        }
    }

    struct TestApp {
        dir: TempDir,
        db_writer: Arc<Writer>,
        keychain: TestKeychain,
    }

    impl TestApp {
        fn new(state: KeychainState) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db = streamline_db::open(&db_path(dir.path())).unwrap();
            Self {
                db_writer: Arc::new(Writer::spawn(db)),
                dir,
                keychain: TestKeychain::new(state),
            }
        }

        /// A fresh `Secrets` on the same database and keychain, as after a restart.
        fn start(&self) -> Secrets {
            Secrets::open(
                Box::new(self.keychain.clone()),
                Arc::clone(&self.db_writer),
                streamline_db::open(&db_path(self.dir.path())).unwrap(),
            )
            .unwrap()
        }

        fn db(&self) -> Connection {
            streamline_db::open(&db_path(self.dir.path())).unwrap()
        }

        fn file_rows(&self) -> i64 {
            self.db()
                .query_row("SELECT COUNT(*) FROM secrets", [], |row| row.get(0))
                .unwrap()
        }

        fn file_blob(&self, secret_ref: &str) -> Option<Vec<u8>> {
            streamline_db::secrets::get(&self.db(), secret_ref).unwrap()
        }

        fn fallback_setting(&self) -> Option<String> {
            streamline_db::settings::get(&self.db(), FILE_FALLBACK_SETTING).unwrap()
        }
    }

    fn db_path(dir: &Path) -> PathBuf {
        dir.join("streamline.db")
    }

    fn password(value: &str) -> SecretString {
        SecretString::from(value)
    }

    fn revealed(password: Option<SecretString>) -> Option<String> {
        password.map(|password| password.expose_secret().to_owned())
    }

    #[test]
    fn a_password_round_trips_through_the_keychain() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();

        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.keychain.stored("encoder:1").as_deref(), Some("hackme"));
        assert_eq!(
            revealed(app.start().resolve("encoder:1")).as_deref(),
            Some("hackme")
        );

        secrets.delete("encoder:1").unwrap();

        assert_eq!(app.keychain.stored("encoder:1"), None);
        assert_eq!(revealed(secrets.resolve("encoder:1")), None);
        assert_eq!(app.file_rows(), 0);
    }

    #[test]
    fn without_a_keychain_nothing_is_stored_before_the_user_chooses() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Err(SecretError::NoKeychain));
        assert_eq!(revealed(secrets.resolve("encoder:1")), None);
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting(), None);
    }

    #[test]
    fn dont_save_keeps_the_password_in_memory_until_the_app_quits() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        secrets.choose_fallback(SecretFallback::AskAtStart).unwrap();
        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::Memory));
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme")
        );
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting().as_deref(), Some("false"));

        let restarted = app.start();
        assert_eq!(revealed(restarted.resolve("encoder:1")), None);
        assert_eq!(
            restarted.store("encoder:1", password("hackme")),
            Ok(SecretStorage::Memory)
        );
    }

    #[test]
    fn opting_in_stores_an_obfuscated_copy_in_the_database() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::LocalFile));
        assert_eq!(app.fallback_setting().as_deref(), Some("true"));
        let blob = app.file_blob("encoder:1").unwrap();
        assert!(!blob.windows(6).any(|window| window == b"hackme"));
        assert_eq!(
            revealed(app.start().resolve("encoder:1")).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn a_password_that_goes_to_the_local_file_replaces_the_one_in_memory() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .keep_in_memory_only("encoder:1", password("hackme-old"))
            .unwrap();

        secrets.store("encoder:1", password("hackme-new")).unwrap();

        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn a_remembered_password_goes_before_the_stored_one_until_the_app_quits_and_leaves_it_alone() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.store("encoder:1", password("hackme-old")).unwrap();

        secrets.remember("encoder:1", password("hackme"));

        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme")
        );
        assert_eq!(revealed(secrets.resolve("encoder:2")), None);
        assert_eq!(app.keychain.delete_calls(), 0);
        assert_eq!(
            revealed(app.start().resolve("encoder:1")).as_deref(),
            Some("hackme-old")
        );
    }

    #[test]
    fn a_password_that_is_stored_replaces_the_remembered_one() {
        for (state, fallback) in [
            (KeychainState::Working, None),
            (KeychainState::Locked, None),
            (KeychainState::Unavailable, Some(SecretFallback::AskAtStart)),
            (KeychainState::Unavailable, Some(SecretFallback::LocalFile)),
        ] {
            let app = TestApp::new(state);
            let secrets = app.start();
            if let Some(fallback) = fallback {
                secrets.choose_fallback(fallback).unwrap();
            }
            secrets.remember("encoder:1", password("hackme-old"));

            secrets.store("encoder:1", password("hackme-new")).unwrap();
            secrets.forget_refused("encoder:1");

            assert_eq!(
                revealed(secrets.resolve("encoder:1")).as_deref(),
                Some("hackme-new"),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn a_refusal_forgets_a_remembered_password_only() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.remember("encoder:1", password("hackme"));
        secrets
            .keep_in_memory_only("encoder:2", password("hackme"))
            .unwrap();

        secrets.forget_refused("encoder:1");
        secrets.forget_refused("encoder:2");

        assert_eq!(revealed(secrets.resolve("encoder:1")), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:2")).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn a_locked_keychain_asks_at_encoder_start() {
        let app = TestApp::new(KeychainState::Working);
        app.start().store("encoder:1", password("hackme")).unwrap();
        app.keychain.set_state(KeychainState::Locked);
        let secrets = app.start();

        assert_eq!(revealed(secrets.resolve("encoder:1")), None);

        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme")
        );
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting(), None);
    }

    #[test]
    fn a_locked_keychain_removes_only_the_old_file_copy_and_never_asks_the_keychain_to_delete() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.store("encoder:1", password("hackme-old")).unwrap();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        streamline_db::secrets::set(&app.db(), "encoder:1", &obfuscate(b"hackme-old"), 0).unwrap();
        app.keychain.set_state(KeychainState::WriteLocked);

        let stored = secrets.store("encoder:1", password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(app.file_blob("encoder:1"), None);
        assert_eq!(
            app.keychain.stored("encoder:1").as_deref(),
            Some("hackme-old")
        );
        assert_eq!(app.keychain.delete_calls(), 0);
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn a_locked_keychain_that_keeps_its_old_copy_still_stores_in_memory() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.store("encoder:1", password("hackme-old")).unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let stored = secrets.store("encoder:1", password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(
            app.keychain.stored("encoder:1").as_deref(),
            Some("hackme-old")
        );
        assert_eq!(app.keychain.delete_calls(), 0);
    }

    #[test]
    fn a_keychain_that_works_again_replaces_the_local_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets.store("encoder:1", password("hackme-old")).unwrap();
        app.keychain.set_state(KeychainState::Working);

        let stored = secrets.store("encoder:1", password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.file_blob("encoder:1"), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn a_saved_password_is_no_failure_when_the_old_file_copy_stays() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        app.db().execute("DROP TABLE secrets", []).unwrap();

        let stored = secrets.store("encoder:1", password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.keychain.stored("encoder:1").as_deref(), Some("hackme"));
    }

    #[test]
    fn delete_removes_the_local_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets.store("encoder:1", password("hackme")).unwrap();

        secrets.delete("encoder:1").unwrap();

        assert_eq!(app.file_rows(), 0);
        assert_eq!(revealed(secrets.resolve("encoder:1")), None);
    }

    #[test]
    fn dont_save_clears_every_local_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets.store("encoder:1", password("hackme-1")).unwrap();
        secrets.store("encoder:2", password("hackme-2")).unwrap();

        secrets.choose_fallback(SecretFallback::AskAtStart).unwrap();

        assert_eq!(app.file_rows(), 0);
        assert_eq!(revealed(app.start().resolve("encoder:1")), None);
    }

    #[test]
    fn delete_and_a_working_keychain_remove_the_local_file_copy_whatever_the_fallback() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets.store("encoder:1", password("hackme-1")).unwrap();
        secrets.store("encoder:2", password("hackme-2")).unwrap();
        streamline_db::settings::set(&app.db(), FILE_FALLBACK_SETTING, "false").unwrap();
        let restarted = app.start();

        restarted.delete("encoder:1").unwrap();
        app.keychain.set_state(KeychainState::Working);
        let stored = restarted.store("encoder:2", password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.file_rows(), 0);
    }

    #[test]
    fn a_password_that_could_not_be_stored_is_kept_in_memory_and_the_old_copy_goes() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.store("encoder:1", password("hackme-old")).unwrap();

        let kept = secrets.keep_in_memory_only("encoder:1", password("hackme-new"));

        assert_eq!(kept, Ok(()));
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(app.keychain.stored("encoder:1"), None);
        assert_eq!(revealed(app.start().resolve("encoder:1")), None);
    }

    #[test]
    fn a_password_kept_in_memory_removes_the_old_local_file_copy_too() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets.store("encoder:1", password("hackme-old")).unwrap();

        secrets
            .keep_in_memory_only("encoder:1", password("hackme-new"))
            .unwrap();

        assert_eq!(app.file_blob("encoder:1"), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(revealed(app.start().resolve("encoder:1")), None);
    }

    #[test]
    fn a_locked_keychain_keeps_its_old_copy_but_the_new_password_still_wins_in_memory() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.store("encoder:1", password("hackme-old")).unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let kept = secrets.keep_in_memory_only("encoder:1", password("hackme-new"));

        assert_eq!(kept, Ok(()));
        assert_eq!(
            revealed(secrets.resolve("encoder:1")).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(
            app.keychain.stored("encoder:1").as_deref(),
            Some("hackme-old")
        );
    }

    #[test]
    fn a_password_kept_in_memory_is_checked_like_a_stored_one() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();

        assert!(matches!(
            secrets.keep_in_memory_only("../encoder", password("hackme")),
            Err(SecretError::Invalid(_))
        ));
        assert!(matches!(
            secrets.keep_in_memory_only("encoder:1", password("")),
            Err(SecretError::Invalid(_))
        ));
        assert_eq!(revealed(secrets.resolve("encoder:1")), None);
    }

    #[test]
    fn the_obfuscated_copy_is_zeroizing_and_round_trips() {
        let blob: Zeroizing<Vec<u8>> = obfuscate(b"hackme");

        assert_ne!(blob.as_slice(), b"hackme");
        assert_eq!(obfuscate(&blob).as_slice(), b"hackme");
    }

    #[test]
    fn invalid_refs_and_passwords_are_refused() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        let too_long_ref = "a".repeat(129);
        let too_long_password = "h".repeat(1025);

        for secret_ref in ["", "encoder 1", "../encoder", "encoder/1", &too_long_ref] {
            assert!(
                matches!(
                    secrets.store(secret_ref, password("hackme")),
                    Err(SecretError::Invalid(_))
                ),
                "{secret_ref:?}"
            );
            assert!(matches!(
                secrets.delete(secret_ref),
                Err(SecretError::Invalid(_))
            ));
        }
        for value in ["", too_long_password.as_str()] {
            assert!(matches!(
                secrets.store("encoder:1", password(value)),
                Err(SecretError::Invalid(_))
            ));
        }
        assert!(secrets.store(&"a".repeat(128), password("hackme")).is_ok());
        assert_eq!(app.keychain.stored("encoder:1"), None);
    }

    #[test]
    fn keychain_errors_never_carry_the_stored_password() {
        let bad_encoding = keychain_error(keyring::Error::BadEncoding(b"hackme-bytes".to_vec()));
        let bad_format = keychain_error(keyring::Error::BadDataFormat(
            b"hackme-bytes".to_vec(),
            Box::new(io::Error::other("malformed")),
        ));

        for err in [bad_encoding, bad_format] {
            assert!(matches!(err, KeychainError::Failed(_)));
            assert!(!format!("{err} {err:?}").contains("hackme"), "{err:?}");
        }
    }

    #[test]
    fn keyring_errors_map_to_what_the_user_is_asked() {
        let platform_error = || Box::new(io::Error::other("platform"));

        assert_eq!(
            keychain_error(keyring::Error::NoEntry),
            KeychainError::NoEntry
        );
        assert_eq!(
            keychain_error(keyring::Error::NoDefaultStore),
            KeychainError::Unavailable
        );
        // A denied prompt on macOS and most Windows errors arrive as platform failures. Only a
        // missing store means there's no keychain.
        assert_eq!(
            keychain_error(keyring::Error::PlatformFailure(platform_error())),
            KeychainError::Locked
        );
        assert_eq!(
            keychain_error(keyring::Error::NoStorageAccess(platform_error())),
            KeychainError::Locked
        );
    }

    #[test]
    fn debug_output_is_redacted() {
        let secret = password("hackme-in-debug");
        let errors = [
            SecretError::NoKeychain,
            SecretError::Invalid("the password is empty".into()),
        ];

        assert!(!format!("{secret:?}").contains("hackme"));
        assert!(!format!("{:?}", Some(secret.clone())).contains("hackme"));
        for err in errors {
            assert!(!format!("{err} {err:?}").contains("hackme"));
        }
    }

    #[derive(Clone, Default)]
    struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

    impl io::Write for CapturedLogs {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            lock(&self.0).extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for CapturedLogs {
        type Writer = CapturedLogs;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn no_password_reaches_the_logs() {
        let logs = CapturedLogs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish();
        let app = TestApp::new(KeychainState::Working);

        tracing::subscriber::with_default(subscriber, || {
            let secrets = app.start();
            secrets.store("encoder:1", password("hackme-1")).unwrap();
            secrets.resolve("encoder:1");
            app.keychain.set_state(KeychainState::Locked);
            secrets.store("encoder:2", password("hackme-2")).unwrap();
            app.start().resolve("encoder:1");
            app.keychain.set_state(KeychainState::Unavailable);
            let _ = secrets.store("encoder:3", password("hackme-3"));
            secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
            secrets.store("encoder:3", password("hackme-3")).unwrap();
            app.start().resolve("encoder:3");
            secrets.delete("encoder:3").unwrap();
        });

        let logged = String::from_utf8(lock(&logs.0).clone()).unwrap();
        assert!(!logged.contains("hackme"), "{logged}");
    }

    #[test]
    fn the_log_file_masks_every_password_the_host_handles() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();

        secrets
            .store("encoder:1", password("hackme-stored"))
            .unwrap();
        lock(&app.keychain.entries).insert("encoder:2".into(), password("hackme-resolved"));
        secrets.resolve("encoder:2");

        assert_eq!(
            logging::redact("auth failed: hackme-stored, then hackme-resolved"),
            "auth failed: [REDACTED], then [REDACTED]"
        );
    }

    /// Writes to the real keychain under a service name of its own, and deletes the entry again.
    #[test]
    #[ignore = "uses the OS keychain; CI runs it on Windows and macOS"]
    fn the_os_keychain_round_trips_a_password() {
        let keychain = OsKeychain::new(format!("streamline-test-{}", std::process::id()));
        let secret_ref = "encoder:round-trip";

        keychain.set(secret_ref, &password("hackme")).unwrap();
        let read = keychain.get(secret_ref);
        let deleted = keychain.delete(secret_ref);

        assert_eq!(read.unwrap().expose_secret(), "hackme");
        assert_eq!(deleted, Ok(()));
        assert_eq!(
            keychain.get(secret_ref).unwrap_err(),
            KeychainError::NoEntry
        );
    }
}
