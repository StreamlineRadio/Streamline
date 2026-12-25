//! Stream passwords. They live in the OS keychain. Without one, the user picks what happens:
//! "Don't save" keeps it in memory until the app quits, "Store in a local file" keeps an
//! obfuscated copy in the database. Nothing falls back silently. Without a stored password, the
//! user is asked for it at encoder start.
//!
//! A password goes in through [`Secrets::store`] and only comes out through
//! [`Secrets::resolve`], in the stream task. Every call can block on the keychain, which may
//! show its unlock prompt, so none of them run on the main thread or an async worker.
//!
//! A password goes in together with the [`StreamServer`] it is for, and only comes out for that
//! server, or for the same one with TLS turned on. So nobody gets a password sent elsewhere by
//! changing the server of an encoder. Only [`Secrets::move_at_save`] gives a stored password
//! another server, and only for the server and the encoder that a yes of the user was held for
//! ([`Secrets::approve_move`]), or to keep it to TLS once the encoder has that. The yes is used
//! once, and lapses after 10 minutes and when the password changes. That needs one record of the
//! server for each keychain entry, and the keychain of Windows ignores the case of a name. So a ref
//! has no capitals: two refs are never the same entry.

use std::collections::HashMap;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use secrecy::zeroize::{Zeroize, Zeroizing};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_db::secrets::{RecordedServer, StoredSecret};
use streamline_db::{Connection, Writer};

use crate::logging;

/// `true` once the user opted in to the local file, `false` once they picked "Don't save".
/// Unset until they're asked.
const FILE_FALLBACK_SETTING: &str = "secrets.fileFallback";

const MAX_REF_LENGTH: usize = 128;
const MAX_PASSWORD_BYTES: usize = 1024;
const OBFUSCATION_KEY: &[u8] = b"\x5aStreamline\xa5\x3c\xc3\x96\x69";

/// How long a yes to a move counts. The dialog of the encoder shows it for as long
/// (`YES_COUNTS_FOR_MS` in `EncoderModal.svelte`).
const YES_COUNTS_FOR: Duration = Duration::from_secs(10 * 60);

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

/// The server a password belongs to. TLS is part of it: a password that was saved for an encrypted
/// connection doesn't go out in the clear. The user name and the mount are not. They change what
/// the server does with the password, and not who gets it.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StreamServer {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

impl StreamServer {
    pub fn is_same_as(&self, other: &Self) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && self.port == other.port
            && self.tls == other.tls
    }

    /// Whether this server may get a stored password that was saved for `saved_for`: the same
    /// server, or the same host and port with TLS turned on, which only protects the password more.
    /// Turning TLS off does not pass.
    pub fn takes_password_saved_for(&self, saved_for: &Self) -> bool {
        self.host.eq_ignore_ascii_case(&saved_for.host)
            && self.port == saved_for.port
            && (self.tls || !saved_for.tls)
    }
}

impl From<RecordedServer> for StreamServer {
    fn from(RecordedServer { host, port, tls }: RecordedServer) -> Self {
        Self { host, port, tls }
    }
}

impl From<&StreamServer> for RecordedServer {
    fn from(StreamServer { host, port, tls }: &StreamServer) -> Self {
        Self {
            host: host.clone(),
            port: *port,
            tls: *tls,
        }
    }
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
    /// The yes of the user to use the stored password of an encoder for another server, by ref.
    /// Changed only while `stored` is held.
    approved_moves: Mutex<HashMap<String, ApprovedMove>>,
    /// Held while a stored password or its server is read or changed, so a password that is being
    /// replaced can't be read as the one of the other server.
    stored: Mutex<()>,
}

/// A stored password that may go from one server to another, once the encoder is saved for the
/// second one.
struct ApprovedMove {
    from: StreamServer,
    to: StreamServer,
    ends_at: Instant,
}

/// A password that is gone when the app quits.
struct InMemoryPassword {
    password: SecretString,
    server: StreamServer,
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
            approved_moves: Mutex::new(HashMap::new()),
            stored: Mutex::default(),
        })
    }

    /// Stores the password for `server` in the keychain, in place of the one stored before.
    /// Without a keychain, it goes where the user's fallback choice says, and before they chose,
    /// nothing is stored. A locked keychain keeps it in memory, so the user is asked again at the
    /// next start of the app. The keychain's own older copy stays, but nothing reads it: deleting
    /// from a locked keychain would show its unlock prompt again, right after the user dismissed
    /// it. The caller tells the user, as [`SecretStorage::KeychainLocked`] says.
    pub fn store(
        &self,
        secret_ref: &str,
        server: &StreamServer,
        password: SecretString,
    ) -> Result<SecretStorage, SecretError> {
        validate_ref(secret_ref)?;
        validate_password(&password)?;
        logging::register_secret(&password);
        let _stored = lock(&self.stored);
        lock(&self.approved_moves).remove(secret_ref);
        // First, so that the app never quits between two steps with a password in the keychain that
        // is on record for the server of the one before.
        self.forget_stored(secret_ref)?;
        match self.keychain.set(secret_ref, &password) {
            Ok(()) => {
                self.record(secret_ref, server, None)?;
                lock(&self.in_memory).remove(secret_ref);
                Ok(SecretStorage::Keychain)
            }
            Err(KeychainError::Locked) => {
                tracing::warn!(
                    secret_ref,
                    "the keychain is locked, keeping the password in memory"
                );
                self.keep_in_memory(secret_ref, server, password);
                Ok(SecretStorage::KeychainLocked)
            }
            Err(KeychainError::Unavailable) => match self.fallback() {
                None => Err(SecretError::NoKeychain),
                Some(SecretFallback::AskAtStart) => {
                    self.keep_in_memory(secret_ref, server, password);
                    Ok(SecretStorage::Memory)
                }
                Some(SecretFallback::LocalFile) => {
                    let blob = obfuscate(password.expose_secret().as_bytes());
                    self.record(secret_ref, server, Some(blob))?;
                    lock(&self.in_memory).remove(secret_ref);
                    Ok(SecretStorage::LocalFile)
                }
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
        server: &StreamServer,
        password: SecretString,
    ) -> Result<(), SecretError> {
        validate_ref(secret_ref)?;
        validate_password(&password)?;
        logging::register_secret(&password);
        let _stored = lock(&self.stored);
        lock(&self.approved_moves).remove(secret_ref);
        self.keep_in_memory(secret_ref, server, password);
        match self.keychain.delete(secret_ref) {
            Ok(()) | Err(KeychainError::NoEntry | KeychainError::Unavailable) => {}
            Err(err) => tracing::warn!(secret_ref, %err, "cannot remove the old keychain copy"),
        }
        if let Err(err) = self.forget_stored(secret_ref) {
            tracing::warn!(secret_ref, %err, "cannot remove the old stored password");
        }
        Ok(())
    }

    /// Remembers a password the user entered at an encoder start until the app quits. The copies
    /// stored before stay, as reaching for them could show the unlock prompt of the keychain.
    pub fn remember(&self, secret_ref: &str, server: &StreamServer, password: SecretString) {
        let remembered = InMemoryPassword {
            password,
            server: server.clone(),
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
                streamline_db::secrets::clear_encrypted(conn)
            }
            SecretFallback::LocalFile => {
                streamline_db::settings::set(conn, FILE_FALLBACK_SETTING, "true")
            }
        })?;
        *lock(&self.fallback) = Some(fallback);
        Ok(())
    }

    /// The server the stored password under `secret_ref` is for, if there is one. A password that
    /// the user entered at an encoder start is not a stored one. It does not read the password:
    /// the keychain may show its unlock prompt for that.
    pub fn stored_server(&self, secret_ref: &str) -> Result<Option<StreamServer>, SecretError> {
        validate_ref(secret_ref)?;
        let _stored = lock(&self.stored);
        self.server_of_stored(secret_ref)
    }

    /// Holds the yes of the user to use the stored password under `secret_ref` for `to` instead of
    /// `from`, the server it is stored for. Whoever calls this has that yes, which no webview can
    /// give: it is the answer to a message of the system. Nothing moves until
    /// [`Secrets::move_at_save`], at the save of the encoder with `to` within 10 minutes. One yes is
    /// held for a ref, and a new one takes the place of the one before. False, and no yes held, when
    /// the password is not stored for `from`.
    pub fn approve_move(
        &self,
        secret_ref: &str,
        from: &StreamServer,
        to: &StreamServer,
    ) -> Result<bool, SecretError> {
        validate_ref(secret_ref)?;
        let _stored = lock(&self.stored);
        let mut approved = lock(&self.approved_moves);
        approved.remove(secret_ref);
        let stored_for = self.server_of_stored(secret_ref)?;
        if !stored_for.is_some_and(|stored_for| stored_for.is_same_as(from)) {
            return Ok(false);
        }
        approved.insert(
            secret_ref.to_owned(),
            ApprovedMove {
                from: from.clone(),
                to: to.clone(),
                // On Linux and macOS an `Instant` stands still while the computer sleeps, so there
                // these are 10 minutes awake.
                ends_at: Instant::now() + YES_COUNTS_FOR,
            },
        );
        Ok(true)
    }

    /// Drops the yes that [`Secrets::approve_move`] holds for `secret_ref`, if there is one.
    pub fn cancel_approved_move(&self, secret_ref: &str) {
        lock(&self.approved_moves).remove(secret_ref);
    }

    /// Saves an encoder with `server` through `save`, and makes the stored password under
    /// `secret_ref` one for `server`, and no longer one for the server it was stored for. That takes
    /// a yes that is held for exactly that move. Without one it only goes to the same server with
    /// TLS turned on, so that it doesn't go out in the clear again without a question. Both are one
    /// write: an encoder is never saved with TLS while its password may still go without. Any save
    /// uses the yes up, also one with another server, but a save that fails changes nothing and
    /// keeps it. False when nothing moved.
    pub fn move_at_save(
        &self,
        secret_ref: &str,
        server: &StreamServer,
        save: impl FnOnce(&Connection) -> Result<(), streamline_db::Error> + Send + 'static,
    ) -> Result<bool, SecretError> {
        let _stored = lock(&self.stored);
        let approved_from = lock(&self.approved_moves)
            .get(secret_ref)
            .filter(|approved| approved.to.is_same_as(server) && Instant::now() < approved.ends_at)
            .map(|approved| approved.from.clone());
        let from = match approved_from {
            Some(from) => Some(from),
            None => self.server_of_stored(secret_ref)?.filter(|stored_for| {
                server.takes_password_saved_for(stored_for) && !server.is_same_as(stored_for)
            }),
        };
        let moved = match from {
            Some(from) => self.move_stored(secret_ref, &from, server, save)?,
            None => {
                self.write(save)?;
                false
            }
        };
        lock(&self.approved_moves).remove(secret_ref);
        Ok(moved)
    }

    /// The server of the stored password. The caller holds `stored`.
    fn server_of_stored(&self, secret_ref: &str) -> Result<Option<StreamServer>, SecretError> {
        if let Some(kept) = lock(&self.in_memory)
            .get(secret_ref)
            .filter(|kept| !kept.entered_at_start)
        {
            return Ok(Some(kept.server.clone()));
        }
        let recorded = streamline_db::secrets::server(&lock(&self.db_reader), secret_ref)?;
        Ok(recorded.map(StreamServer::from))
    }

    /// Moves in one write with `save`, and only while the password is stored for `from`: returns
    /// false when it is not. When it fails, nothing is saved or moved. The caller holds `stored`.
    fn move_stored(
        &self,
        secret_ref: &str,
        from: &StreamServer,
        to: &StreamServer,
        save: impl FnOnce(&Connection) -> Result<(), streamline_db::Error> + Send + 'static,
    ) -> Result<bool, SecretError> {
        let moved_on_record = Arc::new(AtomicBool::new(false));
        self.write({
            let (secret_ref, from, to) = (secret_ref.to_owned(), from.into(), to.into());
            let now = now_millis();
            let recorded = Arc::clone(&moved_on_record);
            move |conn| {
                save(conn)?;
                let done =
                    streamline_db::secrets::move_to_server(conn, &secret_ref, &from, &to, now)?;
                recorded.store(done, Ordering::Release);
                Ok(())
            }
        })?;
        if let Some(kept) = lock(&self.in_memory)
            .get_mut(secret_ref)
            .filter(|kept| !kept.entered_at_start && kept.server.is_same_as(from))
        {
            kept.server = to.clone();
            return Ok(true);
        }
        Ok(moved_on_record.load(Ordering::Acquire))
    }

    /// The password for `secret_ref` at `server`. `None` means the user is asked for it at encoder
    /// start: nothing is stored, what is stored belongs to another server, the keychain is locked,
    /// or there's no keychain and no local file. What they enter goes to the stream, and only comes
    /// here for [`Secrets::remember`]. Only the stream task calls this.
    pub fn resolve(&self, secret_ref: &str, server: &StreamServer) -> Option<SecretString> {
        let password = match self.kept_in_memory(secret_ref, server) {
            Some(password) => password,
            None => self.read_stored(secret_ref, server)?,
        };
        logging::register_secret(&password);
        Some(password)
    }

    /// Removes the password from everywhere it may be stored. When the keychain refuses, the
    /// password stays.
    pub fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        validate_ref(secret_ref)?;
        let _stored = lock(&self.stored);
        lock(&self.approved_moves).remove(secret_ref);
        match self.keychain.delete(secret_ref) {
            Ok(()) | Err(KeychainError::NoEntry | KeychainError::Unavailable) => {}
            Err(err) => return Err(SecretError::Keychain(err.to_string())),
        }
        self.forget_stored(secret_ref)?;
        lock(&self.in_memory).remove(secret_ref);
        Ok(())
    }

    fn fallback(&self) -> Option<SecretFallback> {
        *lock(&self.fallback)
    }

    fn keep_in_memory(&self, secret_ref: &str, server: &StreamServer, password: SecretString) {
        let kept = InMemoryPassword {
            password,
            server: server.clone(),
            entered_at_start: false,
        };
        lock(&self.in_memory).insert(secret_ref.to_owned(), kept);
    }

    fn kept_in_memory(&self, secret_ref: &str, server: &StreamServer) -> Option<SecretString> {
        lock(&self.in_memory)
            .get(secret_ref)
            .filter(|kept| {
                if kept.entered_at_start {
                    kept.server.is_same_as(server)
                } else {
                    server.takes_password_saved_for(&kept.server)
                }
            })
            .map(|kept| kept.password.clone())
    }

    fn read_stored(&self, secret_ref: &str, server: &StreamServer) -> Option<SecretString> {
        let _stored = lock(&self.stored);
        let StoredSecret {
            encrypted_blob,
            host,
            port,
            tls,
        } = streamline_db::secrets::get(&lock(&self.db_reader), secret_ref)
            .inspect_err(|err| tracing::warn!(secret_ref, %err, "cannot read the stored password"))
            .ok()??;
        let encrypted_blob = encrypted_blob.map(Zeroizing::new);
        if !server.takes_password_saved_for(&StreamServer { host, port, tls }) {
            tracing::warn!(secret_ref, "the stored password belongs to another server");
            return None;
        }
        match encrypted_blob {
            Some(blob) => self.read_from_file(secret_ref, &blob),
            None => self.read_from_keychain(secret_ref),
        }
    }

    fn read_from_keychain(&self, secret_ref: &str) -> Option<SecretString> {
        self.keychain
            .get(secret_ref)
            .inspect_err(|err| {
                if *err != KeychainError::NoEntry {
                    tracing::warn!(secret_ref, %err, "cannot read the password from the keychain");
                }
            })
            .ok()
    }

    fn read_from_file(&self, secret_ref: &str, blob: &[u8]) -> Option<SecretString> {
        if self.fallback() != Some(SecretFallback::LocalFile) {
            return None;
        }
        match String::from_utf8(mem::take(&mut *obfuscate(blob))) {
            Ok(password) => Some(SecretString::from(password)),
            Err(err) => {
                err.into_bytes().zeroize();
                tracing::warn!(secret_ref, "the local file holds an unreadable password");
                None
            }
        }
    }

    /// Puts on record that the password under `secret_ref` is stored, and for which server. It is in
    /// `encrypted_blob`, or without one in the keychain.
    fn record(
        &self,
        secret_ref: &str,
        server: &StreamServer,
        encrypted_blob: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<(), SecretError> {
        let secret_ref = secret_ref.to_owned();
        let StreamServer { host, port, tls } = server.clone();
        let now = now_millis();
        self.write(move |conn| {
            let mut secret = StoredSecret {
                encrypted_blob: encrypted_blob.map(|mut blob| mem::take(&mut *blob)),
                host,
                port,
                tls,
            };
            let written = streamline_db::secrets::set(conn, &secret_ref, &secret, now);
            secret.encrypted_blob.zeroize();
            written
        })
    }

    /// Takes the password under `secret_ref` off the record, so that nothing reads it any more. A
    /// copy in the local file goes with it. A copy in the keychain is left there.
    fn forget_stored(&self, secret_ref: &str) -> Result<(), SecretError> {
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
fn validate_ref(secret_ref: &str) -> Result<(), SecretError> {
    let valid = (1..=MAX_REF_LENGTH).contains(&secret_ref.len())
        && secret_ref.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || ":._-".contains(character)
        });
    if valid {
        Ok(())
    } else {
        Err(SecretError::Invalid(format!(
            "a secret ref is 1 to {MAX_REF_LENGTH} lower case letters, digits, `:`, `.`, `_` or `-`"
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
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::{io, thread};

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

    /// An in-memory keychain the test can lock or take away. Like the Credential Manager of Windows,
    /// it ignores the case of a name.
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
                .get(&secret_ref.to_ascii_lowercase())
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
            lock(&self.entries).insert(secret_ref.to_ascii_lowercase(), password.clone());
            Ok(())
        }

        fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError> {
            self.usable()?;
            lock(&self.entries)
                .get(&secret_ref.to_ascii_lowercase())
                .cloned()
                .ok_or(KeychainError::NoEntry)
        }

        fn delete(&self, secret_ref: &str) -> Result<(), KeychainError> {
            *lock(&self.deletes) += 1;
            self.usable()?;
            lock(&self.entries)
                .remove(&secret_ref.to_ascii_lowercase())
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
                .query_row(
                    "SELECT COUNT(*) FROM secrets WHERE encrypted_blob IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        }

        fn file_blob(&self, secret_ref: &str) -> Option<Vec<u8>> {
            streamline_db::secrets::get(&self.db(), secret_ref)
                .unwrap()?
                .encrypted_blob
        }

        fn fallback_setting(&self) -> Option<String> {
            streamline_db::settings::get(&self.db(), FILE_FALLBACK_SETTING).unwrap()
        }
    }

    fn db_path(dir: &Path) -> PathBuf {
        dir.join("streamline.db")
    }

    fn server() -> StreamServer {
        StreamServer {
            host: "radio.example".to_owned(),
            port: 8443,
            tls: true,
        }
    }

    fn other_server() -> StreamServer {
        StreamServer {
            host: "other.example".to_owned(),
            ..server()
        }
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

        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.keychain.stored("encoder:1").as_deref(), Some("hackme"));
        assert_eq!(
            revealed(app.start().resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );

        secrets.delete("encoder:1").unwrap();

        assert_eq!(app.keychain.stored("encoder:1"), None);
        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
        assert_eq!(app.file_rows(), 0);
    }

    #[test]
    fn a_ref_that_only_differs_in_case_gets_no_record_next_to_the_shared_keychain_entry() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();

        let planted = secrets.store("encoder:A1", &other_server(), password("planted"));
        let kept = secrets.keep_in_memory_only("encoder:A1", &other_server(), password("planted"));
        secrets
            .store("encoder:a1", &server(), password("hackme"))
            .unwrap();
        let deleted = secrets.delete("encoder:A1");

        for refused in [planted.map(drop), kept, deleted] {
            assert!(
                matches!(refused, Err(SecretError::Invalid(_))),
                "{refused:?}"
            );
        }
        assert_eq!(
            revealed(secrets.resolve("encoder:A1", &other_server())),
            None
        );
        assert_eq!(
            revealed(secrets.resolve("encoder:a1", &server())).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn without_a_keychain_nothing_is_stored_before_the_user_chooses() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert_eq!(stored, Err(SecretError::NoKeychain));
        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting(), None);
    }

    #[test]
    fn dont_save_keeps_the_password_in_memory_until_the_app_quits() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        secrets.choose_fallback(SecretFallback::AskAtStart).unwrap();
        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::Memory));
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting().as_deref(), Some("false"));

        let restarted = app.start();
        assert_eq!(revealed(restarted.resolve("encoder:1", &server())), None);
        assert_eq!(
            restarted.store("encoder:1", &server(), password("hackme")),
            Ok(SecretStorage::Memory)
        );
    }

    #[test]
    fn opting_in_stores_an_obfuscated_copy_in_the_database() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();

        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::LocalFile));
        assert_eq!(app.fallback_setting().as_deref(), Some("true"));
        let blob = app.file_blob("encoder:1").unwrap();
        assert!(!blob.windows(6).any(|window| window == b"hackme"));
        assert_eq!(
            revealed(app.start().resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn a_password_that_goes_to_the_local_file_replaces_the_one_in_memory() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .keep_in_memory_only("encoder:1", &server(), password("hackme-old"))
            .unwrap();

        secrets
            .store("encoder:1", &server(), password("hackme-new"))
            .unwrap();

        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn a_remembered_password_goes_before_the_stored_one_until_the_app_quits_and_leaves_it_alone() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();

        secrets.remember("encoder:1", &server(), password("hackme"));

        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );
        assert_eq!(revealed(secrets.resolve("encoder:2", &server())), None);
        assert_eq!(app.keychain.delete_calls(), 0);
        assert_eq!(
            revealed(app.start().resolve("encoder:1", &server())).as_deref(),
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
            secrets.remember("encoder:1", &server(), password("hackme-old"));

            secrets
                .store("encoder:1", &server(), password("hackme-new"))
                .unwrap();
            secrets.forget_refused("encoder:1");

            assert_eq!(
                revealed(secrets.resolve("encoder:1", &server())).as_deref(),
                Some("hackme-new"),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn a_refusal_forgets_a_remembered_password_only() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.remember("encoder:1", &server(), password("hackme"));
        secrets
            .keep_in_memory_only("encoder:2", &server(), password("hackme"))
            .unwrap();

        secrets.forget_refused("encoder:1");
        secrets.forget_refused("encoder:2");

        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:2", &server())).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn a_locked_keychain_asks_at_encoder_start() {
        let app = TestApp::new(KeychainState::Working);
        app.start()
            .store("encoder:1", &server(), password("hackme"))
            .unwrap();
        app.keychain.set_state(KeychainState::Locked);
        let secrets = app.start();

        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);

        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );
        assert_eq!(app.file_rows(), 0);
        assert_eq!(app.fallback_setting(), None);
    }

    #[test]
    fn a_locked_keychain_that_keeps_its_old_copy_is_not_asked_to_delete_and_the_copy_is_not_read() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::WriteLocked);

        let stored = secrets.store("encoder:1", &server(), password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(
            app.keychain.stored("encoder:1").as_deref(),
            Some("hackme-old")
        );
        assert_eq!(app.keychain.delete_calls(), 0);
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(revealed(app.start().resolve("encoder:1", &server())), None);
    }

    #[test]
    fn a_locked_keychain_removes_the_old_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let stored = secrets.store("encoder:1", &server(), password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(app.file_blob("encoder:1"), None);
    }

    #[test]
    fn a_locked_keychain_that_keeps_its_old_copy_still_stores_in_memory() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let stored = secrets.store("encoder:1", &server(), password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::KeychainLocked));
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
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
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::Working);

        let stored = secrets.store("encoder:1", &server(), password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.file_blob("encoder:1"), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn a_password_is_not_stored_when_its_server_can_not_be_put_on_record() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        app.db().execute("DROP TABLE secrets", []).unwrap();

        let stored = secrets.store("encoder:1", &server(), password("hackme"));

        assert!(matches!(stored, Err(SecretError::Db(_))), "{stored:?}");
        assert_eq!(app.keychain.stored("encoder:1"), None);
    }

    #[test]
    fn a_password_only_comes_out_for_the_server_it_was_saved_for() {
        let others = [
            other_server(),
            StreamServer {
                port: 8000,
                ..server()
            },
            // The same server, but the password would go out in the clear.
            StreamServer {
                tls: false,
                ..server()
            },
            StreamServer {
                host: "radio.example.evil.example".to_owned(),
                ..server()
            },
        ];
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
            secrets
                .store("encoder:1", &server(), password("hackme"))
                .unwrap();

            for other in &others {
                assert_eq!(
                    revealed(secrets.resolve("encoder:1", other)),
                    None,
                    "{state:?} {fallback:?} {other:?}"
                );
            }
            assert_eq!(
                revealed(secrets.resolve("encoder:1", &server())).as_deref(),
                Some("hackme"),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn turning_tls_on_keeps_the_password_and_turning_it_off_does_not() {
        let plain = StreamServer {
            tls: false,
            ..server()
        };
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
            secrets
                .store("encoder:1", &plain, password("hackme"))
                .unwrap();

            let with_tls = revealed(secrets.resolve("encoder:1", &server()));
            let elsewhere_with_tls = revealed(secrets.resolve("encoder:1", &other_server()));

            assert_eq!(
                with_tls.as_deref(),
                Some("hackme"),
                "{state:?} {fallback:?}"
            );
            assert_eq!(elsewhere_with_tls, None, "{state:?} {fallback:?}");
            assert_eq!(
                revealed(secrets.resolve("encoder:1", &plain)).as_deref(),
                Some("hackme"),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn a_password_that_was_entered_for_a_server_without_tls_does_not_go_to_it_with_tls() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        let plain = StreamServer {
            tls: false,
            ..server()
        };

        secrets.remember("encoder:1", &plain, password("hackme"));

        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
        assert!(secrets.resolve("encoder:1", &plain).is_some());
    }

    #[test]
    fn a_remembered_password_only_comes_out_for_the_server_it_was_entered_for() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &other_server(), password("hackme-stored"))
            .unwrap();

        secrets.remember("encoder:1", &server(), password("hackme"));

        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme")
        );
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &other_server())).as_deref(),
            Some("hackme-stored")
        );
    }

    #[test]
    fn the_host_name_of_a_server_has_no_case() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme"))
            .unwrap();
        let upper_case = StreamServer {
            host: "Radio.Example".to_owned(),
            ..server()
        };

        assert!(secrets.resolve("encoder:1", &upper_case).is_some());
    }

    #[test]
    fn a_password_for_another_server_replaces_the_one_of_the_old_server() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();

        secrets
            .store("encoder:1", &other_server(), password("hackme-new"))
            .unwrap();

        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
        assert_eq!(
            revealed(app.start().resolve("encoder:1", &other_server())).as_deref(),
            Some("hackme-new")
        );
    }

    #[test]
    fn an_old_keychain_copy_never_goes_to_the_server_of_a_password_that_is_kept_elsewhere() {
        for (state, fallback) in [
            (KeychainState::Locked, None),
            (KeychainState::Unavailable, Some(SecretFallback::AskAtStart)),
            (KeychainState::Unavailable, Some(SecretFallback::LocalFile)),
        ] {
            let app = TestApp::new(KeychainState::Working);
            let secrets = app.start();
            if let Some(fallback) = fallback {
                secrets.choose_fallback(fallback).unwrap();
            }
            secrets
                .store("encoder:1", &server(), password("hackme-old"))
                .unwrap();
            app.keychain.set_state(state);
            secrets
                .store("encoder:1", &other_server(), password("hackme-new"))
                .unwrap();

            app.keychain.set_state(KeychainState::Working);
            let resolved = revealed(app.start().resolve("encoder:1", &other_server()));

            let expected =
                (fallback == Some(SecretFallback::LocalFile)).then_some("hackme-new".to_owned());
            assert_eq!(resolved, expected, "{state:?} {fallback:?}");
        }
    }

    /// A keychain that is slow to read: it tells the test, and waits a moment for it to go on.
    struct SlowToRead {
        keychain: TestKeychain,
        reading: mpsc::Sender<()>,
        go_on: Mutex<mpsc::Receiver<()>>,
    }

    impl Keychain for SlowToRead {
        fn set(&self, secret_ref: &str, password: &SecretString) -> Result<(), KeychainError> {
            self.keychain.set(secret_ref, password)
        }

        fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError> {
            let _ = self.reading.send(());
            let _ = lock(&self.go_on).recv_timeout(Duration::from_millis(300));
            self.keychain.get(secret_ref)
        }

        fn delete(&self, secret_ref: &str) -> Result<(), KeychainError> {
            self.keychain.delete(secret_ref)
        }
    }

    #[test]
    fn a_password_that_is_stored_while_the_old_one_is_read_does_not_go_to_the_old_server() {
        let app = TestApp::new(KeychainState::Working);
        app.start()
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        let (reading, read_started) = mpsc::channel();
        let (stored, go_on) = mpsc::channel();
        let keychain = SlowToRead {
            keychain: app.keychain.clone(),
            reading,
            go_on: Mutex::new(go_on),
        };
        let secrets =
            &Secrets::open(Box::new(keychain), Arc::clone(&app.db_writer), app.db()).unwrap();

        let resolved = thread::scope(|scope| {
            scope.spawn(move || {
                read_started.recv().unwrap();
                secrets
                    .store("encoder:1", &other_server(), password("hackme-new"))
                    .unwrap();
                let _ = stored.send(());
            });
            revealed(secrets.resolve("encoder:1", &server()))
        });

        assert_eq!(resolved.as_deref(), Some("hackme-old"));
    }

    #[test]
    fn a_password_that_the_keychain_did_not_take_leaves_no_older_one_on_record() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::Unavailable);

        let stored = secrets.store("encoder:1", &other_server(), password("hackme-new"));

        assert_eq!(stored, Err(SecretError::NoKeychain));
        app.keychain.set_state(KeychainState::Working);
        for server in [server(), other_server()] {
            assert_eq!(revealed(secrets.resolve("encoder:1", &server)), None);
        }
    }

    #[test]
    fn a_password_from_before_the_server_was_on_record_works_for_the_server_of_its_encoder_only() {
        let dir = tempfile::tempdir().unwrap();
        let older_app = streamline_db::open_at_version(&db_path(dir.path()), 8).unwrap();
        older_app
            .execute_batch(
                "INSERT INTO encoder_configs (id, name, type, format, host, port, tls, password_ref)
                     VALUES ('1', 'Main', 'icecast', 'mp3', 'radio.example', 8443, 1, 'encoder:1'),
                            ('2', 'File', 'icecast', 'mp3', 'radio.example', 8443, 1, 'encoder:2');
                 INSERT INTO settings (key, value) VALUES ('secrets.fileFallback', 'true');",
            )
            .unwrap();
        older_app
            .execute(
                "INSERT INTO secrets VALUES ('encoder:2', ?1, 0, 0)",
                [obfuscate(b"hackme-in-file").as_slice()],
            )
            .unwrap();
        drop(older_app);
        let keychain = TestKeychain::new(KeychainState::Working);
        keychain
            .set("encoder:1", &password("hackme-in-keychain"))
            .unwrap();
        let db = || streamline_db::open(&db_path(dir.path())).unwrap();

        let secrets =
            Secrets::open(Box::new(keychain), Arc::new(Writer::spawn(db())), db()).unwrap();

        for (secret_ref, stored) in [
            ("encoder:1", "hackme-in-keychain"),
            ("encoder:2", "hackme-in-file"),
        ] {
            assert_eq!(revealed(secrets.resolve(secret_ref, &other_server())), None);
            assert_eq!(
                revealed(secrets.resolve(secret_ref, &server())).as_deref(),
                Some(stored)
            );
        }
    }

    #[test]
    fn a_password_the_keychain_does_not_delete_stays_in_use() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme"))
            .unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let deleted = secrets.delete("encoder:1");

        assert!(matches!(deleted, Err(SecretError::Keychain(_))));
        app.keychain.set_state(KeychainState::Working);
        assert!(secrets.resolve("encoder:1", &server()).is_some());
    }

    #[test]
    fn delete_removes_the_local_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .store("encoder:1", &server(), password("hackme"))
            .unwrap();

        secrets.delete("encoder:1").unwrap();

        assert_eq!(app.file_rows(), 0);
        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
    }

    #[test]
    fn dont_save_clears_every_local_file_copy() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .store("encoder:1", &server(), password("hackme-1"))
            .unwrap();
        secrets
            .store("encoder:2", &server(), password("hackme-2"))
            .unwrap();

        secrets.choose_fallback(SecretFallback::AskAtStart).unwrap();

        assert_eq!(app.file_rows(), 0);
        assert_eq!(revealed(app.start().resolve("encoder:1", &server())), None);
    }

    #[test]
    fn delete_and_a_working_keychain_remove_the_local_file_copy_whatever_the_fallback() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .store("encoder:1", &server(), password("hackme-1"))
            .unwrap();
        secrets
            .store("encoder:2", &server(), password("hackme-2"))
            .unwrap();
        streamline_db::settings::set(&app.db(), FILE_FALLBACK_SETTING, "false").unwrap();
        let restarted = app.start();

        restarted.delete("encoder:1").unwrap();
        app.keychain.set_state(KeychainState::Working);
        let stored = restarted.store("encoder:2", &server(), password("hackme-new"));

        assert_eq!(stored, Ok(SecretStorage::Keychain));
        assert_eq!(app.file_rows(), 0);
    }

    #[test]
    fn a_password_that_could_not_be_stored_is_kept_in_memory_and_the_old_copy_goes() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();

        let kept = secrets.keep_in_memory_only("encoder:1", &server(), password("hackme-new"));

        assert_eq!(kept, Ok(()));
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(app.keychain.stored("encoder:1"), None);
        assert_eq!(revealed(app.start().resolve("encoder:1", &server())), None);
    }

    #[test]
    fn a_password_kept_in_memory_removes_the_old_local_file_copy_too() {
        let app = TestApp::new(KeychainState::Unavailable);
        let secrets = app.start();
        secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();

        secrets
            .keep_in_memory_only("encoder:1", &server(), password("hackme-new"))
            .unwrap();

        assert_eq!(app.file_blob("encoder:1"), None);
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
            Some("hackme-new")
        );
        assert_eq!(revealed(app.start().resolve("encoder:1", &server())), None);
    }

    #[test]
    fn a_locked_keychain_keeps_its_old_copy_but_the_new_password_still_wins_in_memory() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets
            .store("encoder:1", &server(), password("hackme-old"))
            .unwrap();
        app.keychain.set_state(KeychainState::Locked);

        let kept = secrets.keep_in_memory_only("encoder:1", &server(), password("hackme-new"));

        assert_eq!(kept, Ok(()));
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &server())).as_deref(),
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
            secrets.keep_in_memory_only("../encoder", &server(), password("hackme")),
            Err(SecretError::Invalid(_))
        ));
        assert!(matches!(
            secrets.keep_in_memory_only("encoder:1", &server(), password("")),
            Err(SecretError::Invalid(_))
        ));
        assert_eq!(revealed(secrets.resolve("encoder:1", &server())), None);
    }

    /// Every way a password can be stored, to check that none is left out.
    const STORAGES: [(KeychainState, Option<SecretFallback>); 4] = [
        (KeychainState::Working, None),
        (KeychainState::Locked, None),
        (KeychainState::Unavailable, Some(SecretFallback::AskAtStart)),
        (KeychainState::Unavailable, Some(SecretFallback::LocalFile)),
    ];

    fn app_with_a_password(
        state: KeychainState,
        fallback: Option<SecretFallback>,
        server: &StreamServer,
    ) -> (TestApp, Secrets) {
        let app = TestApp::new(state);
        let secrets = app.start();
        if let Some(fallback) = fallback {
            secrets.choose_fallback(fallback).unwrap();
        }
        secrets
            .store("encoder:1", server, password("hackme"))
            .unwrap();
        (app, secrets)
    }

    /// A save of the encoder with `server`, without the encoder itself.
    fn save_encoder(
        secrets: &Secrets,
        secret_ref: &str,
        server: &StreamServer,
    ) -> Result<bool, SecretError> {
        secrets.move_at_save(secret_ref, server, |_conn| Ok(()))
    }

    #[test]
    fn the_server_of_a_stored_password_is_known_wherever_it_is_stored() {
        for (state, fallback) in STORAGES {
            let (_app, secrets) = app_with_a_password(state, fallback, &server());

            let stored_for = secrets.stored_server("encoder:1").unwrap();

            assert_eq!(
                stored_for.map(|stored| stored.is_same_as(&server())),
                Some(true),
                "{state:?} {fallback:?}"
            );
            assert!(secrets.stored_server("encoder:2").unwrap().is_none());
        }
    }

    #[test]
    fn a_password_that_was_entered_at_the_start_is_not_a_stored_one() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.remember("encoder:1", &server(), password("hackme"));

        assert!(secrets.stored_server("encoder:1").unwrap().is_none());
        secrets
            .store("encoder:1", &other_server(), password("hackme-stored"))
            .unwrap();
        secrets.remember("encoder:1", &server(), password("hackme"));
        let stored_for = secrets.stored_server("encoder:1").unwrap().unwrap();
        assert!(stored_for.is_same_as(&other_server()));
    }

    #[test]
    fn a_ref_that_is_not_valid_has_no_server() {
        let app = TestApp::new(KeychainState::Working);

        let refused = app.start().stored_server("../hackme");

        assert!(matches!(refused, Err(SecretError::Invalid(_))));
    }

    /// The user says yes to the move of the password of `encoder:1`, and the encoder is saved at the
    /// server it moves to.
    fn moved(
        secrets: &Secrets,
        from: &StreamServer,
        to: &StreamServer,
    ) -> Result<bool, SecretError> {
        if !secrets.approve_move("encoder:1", from, to)? {
            return Ok(false);
        }
        save_encoder(secrets, "encoder:1", to)
    }

    #[test]
    fn a_stored_password_moves_to_the_server_it_is_moved_to_and_leaves_the_old_one() {
        for (state, fallback) in STORAGES {
            let (app, secrets) = app_with_a_password(state, fallback, &server());

            let moved = moved(&secrets, &server(), &other_server());

            assert_eq!(moved, Ok(true), "{state:?} {fallback:?}");
            let stored = |secrets: &Secrets, server: &StreamServer| {
                revealed(secrets.resolve("encoder:1", server))
            };
            assert_eq!(stored(&secrets, &server()), None, "{state:?} {fallback:?}");
            assert_eq!(
                stored(&secrets, &other_server()).as_deref(),
                Some("hackme"),
                "{state:?} {fallback:?}"
            );
            // The one in memory is gone after a restart, in any case.
            if state == KeychainState::Working || fallback == Some(SecretFallback::LocalFile) {
                let restarted = app.start();
                assert_eq!(stored(&restarted, &server()), None);
                assert_eq!(
                    stored(&restarted, &other_server()).as_deref(),
                    Some("hackme"),
                    "{state:?} {fallback:?}"
                );
            }
        }
    }

    #[test]
    fn a_password_that_moved_keeps_its_own_server_rules() {
        let plain_elsewhere = StreamServer {
            tls: false,
            ..other_server()
        };
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());

        moved(&secrets, &server(), &plain_elsewhere).unwrap();

        assert!(secrets.resolve("encoder:1", &other_server()).is_some());
        assert!(secrets.resolve("encoder:1", &server()).is_none());
        moved(&secrets, &plain_elsewhere, &server()).unwrap();
        assert!(secrets.resolve("encoder:1", &plain_elsewhere).is_none());
    }

    #[test]
    fn a_password_only_moves_from_the_server_it_is_stored_for() {
        for (state, fallback) in STORAGES {
            let (_app, secrets) = app_with_a_password(state, fallback, &other_server());

            let moved = moved(&secrets, &server(), &server());

            assert_eq!(moved, Ok(false), "{state:?} {fallback:?}");
            assert!(
                secrets.resolve("encoder:1", &other_server()).is_some(),
                "{state:?} {fallback:?}"
            );
            assert!(secrets.resolve("encoder:1", &server()).is_none());
        }
    }

    #[test]
    fn nothing_moves_when_nothing_is_stored_or_the_ref_is_not_valid() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        secrets.remember("encoder:1", &server(), password("hackme"));

        assert_eq!(moved(&secrets, &server(), &other_server()), Ok(false));
        assert!(
            secrets.resolve("encoder:1", &other_server()).is_none(),
            "a password that was entered at the start stays where it is"
        );
        assert!(
            matches!(
                secrets.approve_move("../hackme", &server(), &other_server()),
                Err(SecretError::Invalid(_))
            ),
            "a ref that is not valid"
        );
    }

    #[test]
    fn a_password_that_moved_leaves_the_one_that_was_entered_at_the_start_alone() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        let third = StreamServer {
            port: 9000,
            ..server()
        };
        secrets.remember("encoder:1", &third, password("hackme-entered"));

        moved(&secrets, &server(), &other_server()).unwrap();

        assert_eq!(
            revealed(secrets.resolve("encoder:1", &third)).as_deref(),
            Some("hackme-entered")
        );
        assert_eq!(
            revealed(secrets.resolve("encoder:1", &other_server())).as_deref(),
            Some("hackme")
        );
    }

    #[test]
    fn the_host_name_of_the_servers_has_no_case_when_a_password_moves() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        let upper_case = StreamServer {
            host: "RADIO.example".to_owned(),
            ..server()
        };
        let other_in_capitals = StreamServer {
            host: other_server().host.to_uppercase(),
            ..other_server()
        };
        assert!(
            secrets
                .approve_move("encoder:1", &upper_case, &other_server())
                .unwrap()
        );

        let moved = save_encoder(&secrets, "encoder:1", &other_in_capitals);

        assert_eq!(moved, Ok(true));
    }

    #[test]
    fn a_yes_moves_nothing_until_it_is_used() {
        for (state, fallback) in STORAGES {
            let (_app, secrets) = app_with_a_password(state, fallback, &server());

            let held = secrets.approve_move("encoder:1", &server(), &other_server());

            assert_eq!(held, Ok(true), "{state:?} {fallback:?}");
            assert!(secrets.resolve("encoder:1", &server()).is_some());
            assert!(secrets.resolve("encoder:1", &other_server()).is_none());
            assert!(
                secrets
                    .stored_server("encoder:1")
                    .unwrap()
                    .unwrap()
                    .is_same_as(&server())
            );
        }
    }

    #[test]
    fn a_yes_moves_the_password_to_the_server_of_the_yes_only_and_once() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        let third = StreamServer {
            port: 9000,
            ..server()
        };
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();

        // A save at another server gets nothing, and uses up the yes.
        assert_eq!(save_encoder(&secrets, "encoder:1", &third), Ok(false));
        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );
        assert!(secrets.resolve("encoder:1", &server()).is_some());
        assert!(secrets.resolve("encoder:1", &third).is_none());
        assert!(secrets.resolve("encoder:1", &other_server()).is_none());

        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();
        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(true)
        );
        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );
        assert!(secrets.resolve("encoder:1", &other_server()).is_some());
    }

    #[test]
    fn nothing_moves_without_a_yes() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());

        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );

        assert!(secrets.resolve("encoder:1", &server()).is_some());
        assert!(secrets.resolve("encoder:1", &other_server()).is_none());
    }

    #[test]
    fn a_password_of_an_encoder_that_is_saved_with_tls_stays_with_tls() {
        let without_tls = StreamServer {
            tls: false,
            ..server()
        };
        for (state, fallback) in STORAGES {
            let (_app, secrets) = app_with_a_password(state, fallback, &without_tls);

            let at_the_same_server = save_encoder(&secrets, "encoder:1", &without_tls);
            let with_tls = save_encoder(&secrets, "encoder:1", &server());
            let without_it_again = save_encoder(&secrets, "encoder:1", &without_tls);

            assert_eq!(at_the_same_server, Ok(false), "{state:?} {fallback:?}");
            assert_eq!(with_tls, Ok(true), "{state:?} {fallback:?}");
            assert_eq!(without_it_again, Ok(false), "{state:?} {fallback:?}");
            assert!(
                secrets.resolve("encoder:1", &without_tls).is_none(),
                "{state:?} {fallback:?}"
            );
            assert_eq!(
                revealed(secrets.resolve("encoder:1", &server())).as_deref(),
                Some("hackme"),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn a_password_that_was_entered_at_the_start_does_not_go_along_to_tls() {
        let app = TestApp::new(KeychainState::Working);
        let secrets = app.start();
        let without_tls = StreamServer {
            tls: false,
            ..server()
        };
        secrets.remember("encoder:1", &without_tls, password("hackme"));

        assert_eq!(save_encoder(&secrets, "encoder:1", &server()), Ok(false));

        assert!(secrets.resolve("encoder:1", &without_tls).is_some());
        assert!(secrets.resolve("encoder:1", &server()).is_none());
    }

    #[test]
    fn a_move_that_fails_changes_nothing_and_keeps_the_yes_for_the_next_save() {
        for (state, fallback) in STORAGES {
            let (app, secrets) = app_with_a_password(state, fallback, &server());
            secrets
                .approve_move("encoder:1", &server(), &other_server())
                .unwrap();
            let rename = |from: &str, to: &str| {
                let sql = format!("ALTER TABLE {from} RENAME TO {to}");
                app.db().execute(&sql, []).unwrap();
            };
            rename("secrets", "secrets_out_of_reach");

            let failed = save_encoder(&secrets, "encoder:1", &other_server());

            rename("secrets_out_of_reach", "secrets");
            assert!(
                matches!(failed, Err(SecretError::Db(_))),
                "{state:?} {fallback:?}"
            );
            assert!(secrets.resolve("encoder:1", &server()).is_some());
            assert_eq!(
                save_encoder(&secrets, "encoder:1", &other_server()),
                Ok(true),
                "{state:?} {fallback:?}"
            );
            assert!(secrets.resolve("encoder:1", &other_server()).is_some());
        }
    }

    /// A save of an encoder with `server`, that writes `is_saved` to the settings instead.
    fn save_a_setting(secrets: &Secrets, server: &StreamServer) -> Result<bool, SecretError> {
        secrets.move_at_save("encoder:1", server, |conn| {
            streamline_db::settings::set(conn, "is_saved", "true")
        })
    }

    #[test]
    fn an_encoder_is_not_saved_when_its_password_can_not_move_along() {
        let with_tls = server();
        let without_tls = StreamServer {
            tls: false,
            ..server()
        };
        for (state, fallback) in [
            (KeychainState::Working, None),
            (KeychainState::Unavailable, Some(SecretFallback::LocalFile)),
        ] {
            let (app, secrets) = app_with_a_password(state, fallback, &without_tls);
            let is_saved = || streamline_db::settings::get(&app.db(), "is_saved").unwrap();
            app.db()
                .execute_batch(
                    "CREATE TRIGGER read_only BEFORE UPDATE ON secrets
                     BEGIN SELECT RAISE(ABORT, 'read only'); END",
                )
                .unwrap();

            let failed = save_a_setting(&secrets, &with_tls);

            assert!(matches!(failed, Err(SecretError::Db(_))), "{state:?}");
            assert_eq!(is_saved(), None, "{state:?}");
            app.db().execute_batch("DROP TRIGGER read_only").unwrap();
            assert_eq!(save_a_setting(&secrets, &with_tls), Ok(true), "{state:?}");
            assert_eq!(is_saved().as_deref(), Some("true"), "{state:?}");
            assert!(secrets.resolve("encoder:1", &without_tls).is_none());
        }
    }

    #[test]
    fn a_password_does_not_move_along_with_an_encoder_that_could_not_be_saved() {
        for (state, fallback) in STORAGES {
            let (_app, secrets) = app_with_a_password(state, fallback, &server());
            secrets
                .approve_move("encoder:1", &server(), &other_server())
                .unwrap();

            let failed = secrets.move_at_save("encoder:1", &other_server(), |_conn| {
                Err(streamline_db::Error::WriterStopped)
            });

            assert!(failed.is_err(), "{state:?} {fallback:?}");
            assert!(secrets.resolve("encoder:1", &server()).is_some());
            assert_eq!(
                save_encoder(&secrets, "encoder:1", &other_server()),
                Ok(true),
                "{state:?} {fallback:?}"
            );
        }
    }

    #[test]
    fn a_yes_ends_after_ten_minutes() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        let ten_minutes = Duration::from_secs(600);
        let before = Instant::now();
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();
        let after = Instant::now();
        let ends_at = lock(&secrets.approved_moves)["encoder:1"].ends_at;
        assert!((before + ten_minutes..=after + ten_minutes).contains(&ends_at));

        lock(&secrets.approved_moves)
            .get_mut("encoder:1")
            .unwrap()
            .ends_at = Instant::now();

        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );
        assert!(secrets.resolve("encoder:1", &server()).is_some());
        assert!(secrets.resolve("encoder:1", &other_server()).is_none());
    }

    #[test]
    fn a_yes_that_is_cancelled_moves_nothing() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();

        secrets.cancel_approved_move("encoder:1");

        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );
        assert!(secrets.resolve("encoder:1", &server()).is_some());
    }

    #[test]
    fn a_yes_lapses_when_the_password_is_stored_kept_in_memory_or_deleted() {
        let changes: [fn(&Secrets); 3] = [
            |secrets| {
                secrets
                    .store("encoder:1", &server(), password("hackme-new"))
                    .unwrap();
            },
            |secrets| {
                secrets
                    .keep_in_memory_only("encoder:1", &server(), password("hackme-kept"))
                    .unwrap();
            },
            |secrets| secrets.delete("encoder:1").unwrap(),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
            secrets
                .approve_move("encoder:1", &server(), &other_server())
                .unwrap();

            change(&secrets);
            if index < 2 {
                // The new password is for the old server again, and the yes was for the old one.
                assert!(
                    secrets
                        .stored_server("encoder:1")
                        .unwrap()
                        .unwrap()
                        .is_same_as(&server())
                );
            }

            assert_eq!(
                save_encoder(&secrets, "encoder:1", &other_server()),
                Ok(false),
                "change {index}"
            );
            assert!(secrets.resolve("encoder:1", &other_server()).is_none());
        }
    }

    #[test]
    fn a_yes_is_held_for_one_ref_only() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        secrets
            .store("encoder:2", &server(), password("hackme-second"))
            .unwrap();
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();

        assert_eq!(
            save_encoder(&secrets, "encoder:2", &other_server()),
            Ok(false)
        );

        assert!(secrets.resolve("encoder:2", &server()).is_some());
        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(true)
        );
    }

    #[test]
    fn a_new_yes_takes_the_place_of_the_one_before_and_one_that_is_refused_takes_it_away() {
        let (_app, secrets) = app_with_a_password(KeychainState::Working, None, &server());
        let third = StreamServer {
            port: 9000,
            ..server()
        };
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();
        secrets
            .approve_move("encoder:1", &server(), &third)
            .unwrap();
        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );

        secrets
            .approve_move("encoder:1", &server(), &third)
            .unwrap();
        assert_eq!(
            secrets.approve_move("encoder:1", &other_server(), &third),
            Ok(false),
            "the password is not stored for that server"
        );
        assert_eq!(save_encoder(&secrets, "encoder:1", &third), Ok(false));
        assert!(secrets.resolve("encoder:1", &server()).is_some());
    }

    #[test]
    fn a_yes_does_not_move_a_copy_that_is_gone() {
        let (_app, secrets) = app_with_a_password(
            KeychainState::Unavailable,
            Some(SecretFallback::LocalFile),
            &server(),
        );
        secrets
            .approve_move("encoder:1", &server(), &other_server())
            .unwrap();

        secrets.choose_fallback(SecretFallback::AskAtStart).unwrap();

        assert_eq!(
            save_encoder(&secrets, "encoder:1", &other_server()),
            Ok(false)
        );
        assert!(secrets.resolve("encoder:1", &other_server()).is_none());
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
                    secrets.store(secret_ref, &server(), password("hackme")),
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
                secrets.store("encoder:1", &server(), password(value)),
                Err(SecretError::Invalid(_))
            ));
        }
        assert!(
            secrets
                .store(&"a".repeat(128), &server(), password("hackme"))
                .is_ok()
        );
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
            secrets
                .store("encoder:1", &server(), password("hackme-1"))
                .unwrap();
            secrets.resolve("encoder:1", &server());
            app.keychain.set_state(KeychainState::Locked);
            secrets
                .store("encoder:2", &server(), password("hackme-2"))
                .unwrap();
            app.start().resolve("encoder:1", &server());
            app.keychain.set_state(KeychainState::Unavailable);
            let _ = secrets.store("encoder:3", &server(), password("hackme-3"));
            secrets.choose_fallback(SecretFallback::LocalFile).unwrap();
            secrets
                .store("encoder:3", &server(), password("hackme-3"))
                .unwrap();
            app.start().resolve("encoder:3", &server());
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
            .store("encoder:1", &server(), password("hackme-stored"))
            .unwrap();
        app.start().record("encoder:2", &server(), None).unwrap();
        lock(&app.keychain.entries).insert("encoder:2".into(), password("hackme-resolved"));
        secrets.resolve("encoder:2", &server());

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
