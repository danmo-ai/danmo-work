use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use crate::model_provider::SecretResolver;
use aes_gcm::aead::{Aead, AeadCore, OsRng, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use danmo_agent::AgentError;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

pub struct WorkSecretResolver {
    store: WorkSecretStore,
}
impl WorkSecretResolver {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self::from_store(WorkSecretStore::new(db_path))
    }
    pub fn from_store(store: WorkSecretStore) -> Self {
        Self { store }
    }
    pub fn resolve_sync(&self, secret_ref: &str) -> Result<String, AgentError> {
        if secret_ref.trim().is_empty() {
            return Err(AgentError::Provider("secret_ref is required".into()));
        }
        self.store
            .get(secret_ref)
            .map_err(|error| {
                let recovery_hint = if matches!(
                    &error,
                    SecretStoreError::Crypto(_) | SecretStoreError::Base64(_)
                ) {
                    "; re-enter the API key or reconnect the provider in Settings"
                } else {
                    ""
                };
                AgentError::Provider(format!("read work secret: {error}{recovery_hint}"))
            })?
            .ok_or_else(|| AgentError::Provider(format!("secret not found: {secret_ref}")))
    }
}

#[async_trait]
impl SecretResolver for WorkSecretResolver {
    async fn resolve(&self, _scope: &str, secret_ref: &str) -> Result<String, AgentError> {
        self.resolve_sync(secret_ref)
    }
}

pub fn work_db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("work.db")
}

pub fn model_secret_ref(scope: &str, provider_config_id: &str) -> String {
    format!("model_provider:{scope}:{provider_config_id}")
}

const SECRET_NONCE_LEN: usize = 12;
const SECRET_KEY_LEN: usize = 32;
const SECRET_V2_MAGIC: &[u8; 4] = b"DWK2";
const KEYCHAIN_SERVICE: &str = "work.danmo.secrets";
static SECRET_KEY_FILE_LOCK: Mutex<()> = Mutex::new(());
type ProcessMasterKeyCache = Vec<(PathBuf, &'static str, ActiveMasterKey)>;
static PROCESS_MASTER_KEYS: OnceLock<Mutex<ProcessMasterKeyCache>> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum SecretStoreError {
    #[error("secret store sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("secret store I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("secret encryption error: {0}")]
    Crypto(String),
    #[error("secret base64 error: {0}")]
    Base64(#[from] base64::DecodeError),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSecretStorageStatus {
    pub backend: String,
    pub fallback: bool,
    pub pending_migration: usize,
}

#[derive(Clone)]
struct ActiveMasterKey {
    key: Zeroizing<[u8; SECRET_KEY_LEN]>,
    backend: &'static str,
    fallback: bool,
}

#[allow(dead_code)]
#[derive(Clone)]
enum MasterKeyBackend {
    System,
    File,
    #[cfg(test)]
    Mock(Arc<MockKeychain>),
}

struct MasterKeyManager {
    db_path: PathBuf,
    backend: MasterKeyBackend,
    cached: Mutex<Option<ActiveMasterKey>>,
}

impl MasterKeyManager {
    fn new(db_path: PathBuf, backend: MasterKeyBackend) -> Self {
        Self {
            db_path,
            backend,
            cached: Mutex::new(None),
        }
    }

    fn active(&self) -> Result<ActiveMasterKey, SecretStoreError> {
        self.active_with_policy(false)
    }

    /// Settings and startup may retry a previously unavailable system keychain.
    /// Composer sends and other hot-path secret reads keep using the cached key.
    fn refresh_preferred(&self) -> Result<ActiveMasterKey, SecretStoreError> {
        self.active_with_policy(true)
    }

    fn active_with_policy(
        &self,
        retry_fallback: bool,
    ) -> Result<ActiveMasterKey, SecretStoreError> {
        if let Some(key) = configured_secret_key() {
            return Ok(ActiveMasterKey {
                key: Zeroizing::new(key),
                backend: "environment",
                fallback: false,
            });
        }
        if let Some(key) = self.cached_key()? {
            if !(retry_fallback && key.fallback) {
                return Ok(key);
            }
        }

        match &self.backend {
            MasterKeyBackend::File => {
                let key = load_or_create_persistent_key(&self.db_path)?;
                let active = ActiveMasterKey {
                    key: Zeroizing::new(key),
                    backend: "local-file",
                    fallback: false,
                };
                self.cache(active.clone())?;
                Ok(active)
            }
            MasterKeyBackend::System => self.load_system_or_fallback(load_or_create_system_key),
            #[cfg(test)]
            MasterKeyBackend::Mock(keychain) => {
                let keychain = keychain.clone();
                self.load_system_or_fallback(move |db_path| {
                    load_or_create_mock_key(db_path, &keychain)
                })
            }
        }
    }

    fn load_system_or_fallback(
        &self,
        load_system: impl FnOnce(&Path) -> Result<[u8; SECRET_KEY_LEN], SecretStoreError>,
    ) -> Result<ActiveMasterKey, SecretStoreError> {
        match load_system(&self.db_path) {
            Ok(key) => {
                let active = ActiveMasterKey {
                    key: Zeroizing::new(key),
                    backend: "system-keychain",
                    fallback: false,
                };
                self.cache(active.clone())?;
                Ok(active)
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "system keychain unavailable; using the local encrypted-secret key file"
                );
                let active = ActiveMasterKey {
                    key: Zeroizing::new(load_or_create_persistent_key(&self.db_path)?),
                    backend: "local-file",
                    fallback: true,
                };
                // Cache the fallback so a locked keychain is not prompted again
                // on every composer send. Settings refresh and decrypt failure
                // still retry the preferred backend.
                self.cache(active.clone())?;
                Ok(active)
            }
        }
    }

    fn cached_key(&self) -> Result<Option<ActiveMasterKey>, SecretStoreError> {
        if let Some(key) = self
            .cached
            .lock()
            .map_err(|_| SecretStoreError::Crypto("master key cache lock is poisoned".into()))?
            .clone()
        {
            return Ok(Some(key));
        }
        if let Some(key) = process_cached_key(&self.db_path, self.backend_tag())? {
            self.cache_local(key.clone())?;
            return Ok(Some(key));
        }
        Ok(None)
    }

    fn cache(&self, key: ActiveMasterKey) -> Result<(), SecretStoreError> {
        self.cache_local(key.clone())?;
        store_process_cached_key(&self.db_path, self.backend_tag(), key)
    }

    fn backend_tag(&self) -> &'static str {
        match self.backend {
            MasterKeyBackend::File => "file",
            MasterKeyBackend::System => "system",
            #[cfg(test)]
            MasterKeyBackend::Mock(_) => "mock",
        }
    }

    fn cache_local(&self, key: ActiveMasterKey) -> Result<(), SecretStoreError> {
        *self
            .cached
            .lock()
            .map_err(|_| SecretStoreError::Crypto("master key cache lock is poisoned".into()))? =
            Some(key);
        Ok(())
    }
}

fn process_master_keys() -> &'static Mutex<ProcessMasterKeyCache> {
    PROCESS_MASTER_KEYS.get_or_init(|| Mutex::new(Vec::new()))
}

fn stable_db_path(db_path: &Path) -> PathBuf {
    if let Ok(canonical) = db_path.canonicalize() {
        return canonical;
    }
    let absolute = if db_path.is_absolute() {
        db_path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(db_path)
    };
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => parent
            .canonicalize()
            .map(|canonical| canonical.join(name))
            .unwrap_or(absolute),
        _ => absolute,
    }
}

fn process_cached_key(
    db_path: &Path,
    backend: &str,
) -> Result<Option<ActiveMasterKey>, SecretStoreError> {
    let path = stable_db_path(db_path);
    let keys = process_master_keys().lock().map_err(|_| {
        SecretStoreError::Crypto("process master key cache lock is poisoned".into())
    })?;
    Ok(keys
        .iter()
        .find(|(cached_path, cached_backend, _)| cached_path == &path && *cached_backend == backend)
        .map(|(_, _, key)| key.clone()))
}

fn store_process_cached_key(
    db_path: &Path,
    backend: &'static str,
    key: ActiveMasterKey,
) -> Result<(), SecretStoreError> {
    let path = stable_db_path(db_path);
    let mut keys = process_master_keys().lock().map_err(|_| {
        SecretStoreError::Crypto("process master key cache lock is poisoned".into())
    })?;
    if let Some((_, _, cached)) = keys
        .iter_mut()
        .find(|(cached_path, cached_backend, _)| cached_path == &path && *cached_backend == backend)
    {
        *cached = key;
    } else {
        keys.push((path, backend, key));
    }
    Ok(())
}

/// AES-256-GCM secrets in work.db. Version 2 binds every ciphertext to its
/// secret_ref with AAD. The master key lives in the OS keychain when available,
/// then WORK_SECRET_KEY for managed deployments, then a 0600 installation file.
#[derive(Clone)]
pub struct WorkSecretStore {
    db_path: PathBuf,
    master_keys: Arc<MasterKeyManager>,
}

pub(crate) struct SecretBackup {
    encoded: Option<String>,
}

impl WorkSecretStore {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        let db_path = db_path.into();
        #[cfg(test)]
        let backend = MasterKeyBackend::File;
        #[cfg(not(test))]
        let backend = MasterKeyBackend::System;
        Self::with_backend(db_path, backend)
    }

    fn with_backend(db_path: PathBuf, backend: MasterKeyBackend) -> Self {
        Self {
            master_keys: Arc::new(MasterKeyManager::new(db_path.clone(), backend)),
            db_path,
        }
    }

    #[cfg(test)]
    fn with_mock_keychain(db_path: PathBuf, keychain: Arc<MockKeychain>) -> Self {
        Self::with_backend(db_path, MasterKeyBackend::Mock(keychain))
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn open(&self) -> Result<Connection, SecretStoreError> {
        if let Some(parent) = self.db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&self.db_path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS secrets (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);",
        )?;
        Ok(conn)
    }

    /// Initialize the selected backend before serving concurrent requests.
    pub fn initialize(&self) -> Result<WorkSecretStorageStatus, SecretStoreError> {
        self.storage_status()
    }

    pub fn storage_status(&self) -> Result<WorkSecretStorageStatus, SecretStoreError> {
        let active = self.master_keys.refresh_preferred()?;
        let conn = self.open()?;
        let mut statement = conn.prepare("SELECT value FROM secrets")?;
        let encoded = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut pending_migration = 0;
        for value in encoded {
            let value = value?;
            let is_v2 = STANDARD
                .decode(value)
                .ok()
                .is_some_and(|raw| raw.starts_with(SECRET_V2_MAGIC));
            if !is_v2 {
                pending_migration += 1;
            }
        }
        Ok(WorkSecretStorageStatus {
            backend: active.backend.into(),
            fallback: active.fallback,
            pending_migration,
        })
    }

    pub fn put(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
        validate_secret_ref(key)?;
        let active = self.master_keys.active()?;
        let encrypted = encrypt_secret_v2(value, &active.key, key)?;
        self.replace_raw(key, encrypted)
    }

    fn replace_raw(&self, key: &str, encrypted: String) -> Result<(), SecretStoreError> {
        let updated_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or_default();
        let conn = self.open()?;
        conn.execute(
            "INSERT INTO secrets(key, value, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, encrypted, updated_at],
        )?;
        Ok(())
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
        validate_secret_ref(key)?;
        let conn = self.open()?;
        let encoded: Option<String> = conn
            .query_row("SELECT value FROM secrets WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(encoded) = encoded else {
            return Ok(None);
        };
        self.decrypt_stored_secret(&conn, key, &encoded).map(Some)
    }

    fn decrypt_stored_secret(
        &self,
        conn: &Connection,
        key: &str,
        encoded: &str,
    ) -> Result<String, SecretStoreError> {
        let raw = STANDARD.decode(encoded)?;
        let active = self.master_keys.active()?;
        if raw.starts_with(SECRET_V2_MAGIC) {
            match decrypt_raw_secret_v2(&raw, &active.key, key) {
                Ok(secret) => return Ok(secret),
                Err(error) => {
                    if active.fallback {
                        if let Ok(preferred) = self.master_keys.refresh_preferred() {
                            if preferred.key.as_slice() != active.key.as_slice() {
                                if let Ok(secret) = decrypt_raw_secret_v2(&raw, &preferred.key, key)
                                {
                                    return Ok(secret);
                                }
                            }
                        }
                    }
                    let Some(file_key) = read_persistent_key(&self.db_path)? else {
                        return Err(error);
                    };
                    if file_key == *active.key {
                        return Err(error);
                    }
                    // A previous keychain outage may have written v2 ciphertext
                    // with the local fallback key. Recover and migrate it as soon
                    // as the preferred backend becomes available again.
                    let secret = decrypt_raw_secret_v2(&raw, &file_key, key)?;
                    let migrated = encrypt_secret_v2(&secret, &active.key, key)?;
                    conn.execute(
                        "UPDATE secrets SET value = ?2 WHERE key = ?1 AND value = ?3",
                        params![key, migrated, encoded],
                    )?;
                    return Ok(secret);
                }
            }
        }

        let mut candidates = vec![active.key.clone()];
        if let Some(file_key) = read_persistent_key(&self.db_path)? {
            let file_key = Zeroizing::new(file_key);
            if !candidates.iter().any(|candidate| **candidate == *file_key) {
                candidates.push(file_key);
            }
        }
        for candidate in legacy_secret_keys().into_iter().map(Zeroizing::new) {
            if !candidates
                .iter()
                .any(|existing| existing.as_slice() == candidate.as_slice())
            {
                candidates.push(candidate);
            }
        }

        let mut decryption_error = None;
        for candidate in candidates {
            match decrypt_raw_secret_v1(&raw, &candidate) {
                Ok(secret) => {
                    let migrated = encrypt_secret_v2(&secret, &active.key, key)?;
                    // Never overwrite a credential concurrently replaced by put().
                    conn.execute(
                        "UPDATE secrets SET value = ?2 WHERE key = ?1 AND value = ?3",
                        params![key, migrated, encoded],
                    )?;
                    return Ok(secret);
                }
                Err(error @ SecretStoreError::Crypto(_)) => decryption_error = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(decryption_error.unwrap_or_else(|| {
            SecretStoreError::Crypto("no compatible secret encryption key is available".into())
        }))
    }

    pub fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        let conn = self.open()?;
        conn.execute("DELETE FROM secrets WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn delete_prefix(&self, prefix: &str) -> Result<(), SecretStoreError> {
        let conn = self.open()?;
        conn.execute(
            "DELETE FROM secrets WHERE key LIKE ?1",
            [format!("{prefix}%")],
        )?;
        Ok(())
    }

    pub(crate) fn backup(&self, key: &str) -> Result<SecretBackup, SecretStoreError> {
        let conn = self.open()?;
        let encoded = conn
            .query_row("SELECT value FROM secrets WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(SecretBackup { encoded })
    }

    pub(crate) fn restore(&self, key: &str, backup: SecretBackup) -> Result<(), SecretStoreError> {
        match backup.encoded {
            Some(encoded) => self.replace_raw(key, encoded),
            None => self.delete(key),
        }
    }
}

fn validate_secret_ref(key: &str) -> Result<(), SecretStoreError> {
    if key.trim().is_empty() {
        Err(SecretStoreError::Crypto("secret_ref is required".into()))
    } else {
        Ok(())
    }
}

fn configured_secret_key() -> Option<[u8; SECRET_KEY_LEN]> {
    std::env::var("WORK_SECRET_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .map(|seed| hash_secret_seed(&seed))
}

fn legacy_secret_key_for_host(hostname: &str) -> [u8; SECRET_KEY_LEN] {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    hash_secret_seed(&format!("danmo-work|{hostname}|{home}"))
}

fn hash_secret_seed(seed: &str) -> [u8; SECRET_KEY_LEN] {
    let digest = Sha256::digest(seed.as_bytes());
    let mut key = [0u8; SECRET_KEY_LEN];
    key.copy_from_slice(&digest);
    key
}

fn legacy_secret_keys() -> Vec<[u8; SECRET_KEY_LEN]> {
    let hostname = machine_hostname();
    let without_domain = hostname.split('.').next().unwrap_or(&hostname);
    let candidates = [
        hostname.clone(),
        without_domain.to_owned(),
        hostname.to_lowercase(),
        without_domain.to_lowercase(),
    ];
    let mut keys = Vec::new();
    for hostname in candidates {
        let key = legacy_secret_key_for_host(&hostname);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

fn persistent_key_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("secret-key")
}

fn read_persistent_key(db_path: &Path) -> Result<Option<[u8; SECRET_KEY_LEN]>, SecretStoreError> {
    match std::fs::read(persistent_key_path(db_path)) {
        Ok(raw) => {
            let key: [u8; SECRET_KEY_LEN] = raw.try_into().map_err(|_| {
                SecretStoreError::Crypto(format!(
                    "persisted secret key must contain exactly {SECRET_KEY_LEN} bytes"
                ))
            })?;
            Ok(Some(key))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn load_or_create_persistent_key(db_path: &Path) -> Result<[u8; SECRET_KEY_LEN], SecretStoreError> {
    if let Some(key) = read_persistent_key(db_path)? {
        return Ok(key);
    }
    let _guard = SECRET_KEY_FILE_LOCK.lock().map_err(|_| {
        SecretStoreError::Crypto("secret key initialization lock is poisoned".into())
    })?;
    if let Some(key) = read_persistent_key(db_path)? {
        return Ok(key);
    }
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let key = random_secret_key();
    let key_path = persistent_key_path(db_path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&key_path) {
        Ok(mut file) => {
            if let Err(error) = file.write_all(&key).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = std::fs::remove_file(&key_path);
                return Err(error.into());
            }
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            read_persistent_key(db_path)?.ok_or_else(|| {
                SecretStoreError::Crypto("persisted secret key disappeared during setup".into())
            })
        }
        Err(error) => Err(error.into()),
    }
}

fn random_secret_key() -> [u8; SECRET_KEY_LEN] {
    let generated = Aes256Gcm::generate_key(&mut OsRng);
    let mut key = [0u8; SECRET_KEY_LEN];
    key.copy_from_slice(&generated);
    key
}

fn keychain_account(db_path: &Path) -> String {
    let absolute = db_path.canonicalize().unwrap_or_else(|_| {
        if db_path.is_absolute() {
            db_path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(db_path)
        }
    });
    let digest = Sha256::digest(absolute.to_string_lossy().as_bytes());
    let id = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("v1:{id}")
}

fn load_or_create_system_key(db_path: &Path) -> Result<[u8; SECRET_KEY_LEN], SecretStoreError> {
    let _guard = SECRET_KEY_FILE_LOCK.lock().map_err(|_| {
        SecretStoreError::Crypto("secret key initialization lock is poisoned".into())
    })?;
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, &keychain_account(db_path))
        .map_err(|error| SecretStoreError::Crypto(format!("open system keychain: {error}")))?;
    match entry.get_password() {
        Ok(encoded) => decode_keychain_key(&encoded),
        Err(keyring::Error::NoEntry) => {
            let generated = random_secret_key();
            entry
                .set_password(&STANDARD.encode(generated))
                .map_err(|error| {
                    SecretStoreError::Crypto(format!("write system keychain: {error}"))
                })?;
            // Re-read so concurrent initializers converge on the persisted key.
            let encoded = entry.get_password().map_err(|error| {
                SecretStoreError::Crypto(format!("read initialized system keychain: {error}"))
            })?;
            decode_keychain_key(&encoded)
        }
        Err(error) => Err(SecretStoreError::Crypto(format!(
            "read system keychain: {error}"
        ))),
    }
}

fn decode_keychain_key(encoded: &str) -> Result<[u8; SECRET_KEY_LEN], SecretStoreError> {
    let mut raw = Zeroizing::new(STANDARD.decode(encoded)?);
    let key: [u8; SECRET_KEY_LEN] = raw.as_slice().try_into().map_err(|_| {
        SecretStoreError::Crypto(format!(
            "system keychain secret must contain exactly {SECRET_KEY_LEN} bytes"
        ))
    })?;
    raw.zeroize();
    Ok(key)
}

fn machine_hostname() -> String {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: buffer is valid for the given length and gethostname writes NUL-terminated bytes.
        let status =
            unsafe { libc::gethostname(buffer.as_mut_ptr() as *mut libc::c_char, buffer.len()) };
        if status == 0 {
            let end = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            String::from_utf8_lossy(&buffer[..end]).into_owned()
        } else {
            String::new()
        }
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}

#[cfg(test)]
fn encrypt_secret_v1(plain: &str, key: &[u8; SECRET_KEY_LEN]) -> Result<String, SecretStoreError> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(&nonce, plain.as_bytes())
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let mut raw = Vec::with_capacity(SECRET_NONCE_LEN + ciphertext.len());
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ciphertext);
    Ok(STANDARD.encode(raw))
}

fn encrypt_secret_v2(
    plain: &str,
    key: &[u8; SECRET_KEY_LEN],
    secret_ref: &str,
) -> Result<String, SecretStoreError> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plain.as_bytes(),
                aad: secret_ref.as_bytes(),
            },
        )
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let mut raw = Vec::with_capacity(SECRET_V2_MAGIC.len() + SECRET_NONCE_LEN + ciphertext.len());
    raw.extend_from_slice(SECRET_V2_MAGIC);
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ciphertext);
    Ok(STANDARD.encode(raw))
}

fn decrypt_raw_secret_v1(
    raw: &[u8],
    key: &[u8; SECRET_KEY_LEN],
) -> Result<String, SecretStoreError> {
    if raw.len() < SECRET_NONCE_LEN + 16 {
        return Err(SecretStoreError::Crypto("ciphertext too short".into()));
    }
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let nonce = Nonce::from_slice(&raw[..SECRET_NONCE_LEN]);
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(nonce, &raw[SECRET_NONCE_LEN..])
            .map_err(|error| SecretStoreError::Crypto(error.to_string()))?,
    );
    String::from_utf8(plaintext.to_vec())
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))
}

fn decrypt_raw_secret_v2(
    raw: &[u8],
    key: &[u8; SECRET_KEY_LEN],
    secret_ref: &str,
) -> Result<String, SecretStoreError> {
    if raw.len() < SECRET_V2_MAGIC.len() + SECRET_NONCE_LEN + 16
        || !raw.starts_with(SECRET_V2_MAGIC)
    {
        return Err(SecretStoreError::Crypto(
            "invalid version 2 ciphertext".into(),
        ));
    }
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let nonce_start = SECRET_V2_MAGIC.len();
    let nonce = Nonce::from_slice(&raw[nonce_start..nonce_start + SECRET_NONCE_LEN]);
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &raw[nonce_start + SECRET_NONCE_LEN..],
                    aad: secret_ref.as_bytes(),
                },
            )
            .map_err(|error| SecretStoreError::Crypto(error.to_string()))?,
    );
    String::from_utf8(plaintext.to_vec())
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))
}

#[cfg(test)]
#[derive(Default)]
struct MockKeychain {
    key: Mutex<Option<[u8; SECRET_KEY_LEN]>>,
    unavailable: std::sync::atomic::AtomicBool,
    reads: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
fn load_or_create_mock_key(
    _db_path: &Path,
    keychain: &MockKeychain,
) -> Result<[u8; SECRET_KEY_LEN], SecretStoreError> {
    keychain
        .reads
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if keychain
        .unavailable
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(SecretStoreError::Crypto("mock keychain unavailable".into()));
    }
    let mut stored = keychain.key.lock().unwrap();
    Ok(*stored.get_or_insert_with(random_secret_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert_v1(
        store: &WorkSecretStore,
        secret_ref: &str,
        secret: &str,
        key: &[u8; 32],
    ) -> String {
        let encoded = encrypt_secret_v1(secret, key).unwrap();
        store
            .open()
            .unwrap()
            .execute(
                "INSERT INTO secrets(key, value, updated_at) VALUES (?1, ?2, 1)",
                params![secret_ref, encoded],
            )
            .unwrap();
        encoded
    }

    #[tokio::test]
    async fn resolves_model_provider_secret_from_encrypted_work_store() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let store = WorkSecretStore::new(&path);
        store
            .put("model_provider:default:deepseek", "secret-value")
            .unwrap();
        let resolver = WorkSecretResolver::new(&path);
        assert_eq!(
            resolver
                .resolve("default", "model_provider:default:deepseek")
                .await
                .unwrap(),
            "secret-value"
        );
        assert!(resolver
            .resolve("default", "model_provider:default:missing")
            .await
            .is_err());
    }

    #[test]
    fn system_keychain_master_key_does_not_create_local_key_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let keychain = Arc::new(MockKeychain::default());
        let store = WorkSecretStore::with_mock_keychain(path.clone(), keychain.clone());
        store.put("provider", "secret").unwrap();
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert!(read_persistent_key(&path).unwrap().is_none());
        assert!(keychain.key.lock().unwrap().is_some());
        let status = store.storage_status().unwrap();
        assert_eq!(status.backend, "system-keychain");
        assert!(!status.fallback);
        assert_eq!(status.pending_migration, 0);
    }

    #[test]
    fn unavailable_system_keychain_falls_back_to_restricted_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let keychain = Arc::new(MockKeychain {
            unavailable: std::sync::atomic::AtomicBool::new(true),
            ..Default::default()
        });
        let store = WorkSecretStore::with_mock_keychain(path.clone(), keychain);
        store.put("provider", "secret").unwrap();
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert!(read_persistent_key(&path).unwrap().is_some());
        let status = store.storage_status().unwrap();
        assert_eq!(status.backend, "local-file");
        assert!(status.fallback);
    }

    #[test]
    fn cached_system_keychain_is_read_once_across_secret_accesses() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let keychain = Arc::new(MockKeychain::default());
        let store = WorkSecretStore::with_mock_keychain(path.clone(), keychain.clone());
        store.put("provider", "secret").unwrap();
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        let other = WorkSecretStore::with_mock_keychain(path, keychain.clone());
        assert_eq!(other.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(
            keychain.reads.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "composer sends must reuse the process master key"
        );
    }

    #[test]
    fn fallback_master_key_is_cached_until_settings_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let keychain = Arc::new(MockKeychain {
            unavailable: std::sync::atomic::AtomicBool::new(true),
            ..Default::default()
        });
        let store = WorkSecretStore::with_mock_keychain(path.clone(), keychain.clone());
        store.put("provider", "secret").unwrap();
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(
            keychain.reads.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a locked keychain must not be retried on every secret read"
        );

        keychain
            .unavailable
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(
            keychain.reads.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "hot-path reads keep the cached fallback key"
        );

        let status = store.storage_status().unwrap();
        assert_eq!(status.backend, "system-keychain");
        assert!(!status.fallback);
        assert_eq!(keychain.reads.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(store.get("provider").unwrap().as_deref(), Some("secret"));
        let active = store.master_keys.active().unwrap();
        let raw = STANDARD
            .decode(store.backup("provider").unwrap().encoded.unwrap())
            .unwrap();
        assert_eq!(
            decrypt_raw_secret_v2(&raw, &active.key, "provider").unwrap(),
            "secret"
        );
    }

    #[test]
    fn decrypt_retries_keychain_when_fallback_cannot_open_ciphertext() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let keychain = Arc::new(MockKeychain::default());
        let writer = WorkSecretStore::with_mock_keychain(path.clone(), keychain.clone());
        writer.put("provider", "secret").unwrap();
        let encoded = writer.backup("provider").unwrap().encoded.unwrap();

        // Simulate a new process that starts while the keychain is locked:
        // the cached system key is gone, and the first read falls back.
        let cache_path = stable_db_path(&path);
        process_master_keys()
            .lock()
            .unwrap()
            .retain(|(cached_path, backend, _)| {
                !(cached_path == &cache_path && *backend == "mock")
            });
        keychain
            .unavailable
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let reader = WorkSecretStore::with_mock_keychain(path, keychain.clone());
        assert!(reader.get("provider").is_err());

        keychain
            .unavailable
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(reader.get("provider").unwrap().as_deref(), Some("secret"));
        assert_eq!(
            reader.backup("provider").unwrap().encoded.as_deref(),
            Some(encoded.as_str())
        );
    }

    #[test]
    fn legacy_machine_secret_migrates_to_versioned_aad_ciphertext() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let store = WorkSecretStore::new(&path);
        let old_hostname = machine_hostname();
        let old_hostname = old_hostname.split('.').next().unwrap_or(&old_hostname);
        let legacy_key = legacy_secret_key_for_host(old_hostname);
        insert_v1(
            &store,
            "model_provider:default:legacy",
            "legacy-secret",
            &legacy_key,
        );
        assert!(read_persistent_key(&path).unwrap().is_none());

        assert_eq!(
            store
                .get("model_provider:default:legacy")
                .unwrap()
                .as_deref(),
            Some("legacy-secret")
        );
        let persistent_key = read_persistent_key(&path).unwrap().unwrap();
        assert_ne!(persistent_key, legacy_key);
        let conn = Connection::open(&path).unwrap();
        let migrated: String = conn
            .query_row(
                "SELECT value FROM secrets WHERE key = ?1",
                ["model_provider:default:legacy"],
                |row| row.get(0),
            )
            .unwrap();
        let migrated = STANDARD.decode(migrated).unwrap();
        assert!(migrated.starts_with(SECRET_V2_MAGIC));
        assert_eq!(
            decrypt_raw_secret_v2(&migrated, &persistent_key, "model_provider:default:legacy")
                .unwrap(),
            "legacy-secret"
        );
        assert!(decrypt_raw_secret_v1(&migrated, &legacy_key).is_err());
        assert_eq!(store.storage_status().unwrap().pending_migration, 0);
    }

    #[test]
    fn installation_file_secret_migrates_into_system_keychain() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let file_store = WorkSecretStore::new(&path);
        let file_key = load_or_create_persistent_key(&path).unwrap();
        insert_v1(&file_store, "provider", "secret", &file_key);

        let keychain = Arc::new(MockKeychain::default());
        let system_store = WorkSecretStore::with_mock_keychain(path.clone(), keychain);
        assert_eq!(
            system_store.get("provider").unwrap().as_deref(),
            Some("secret")
        );
        let active = system_store.master_keys.active().unwrap();
        let encoded: String = system_store
            .open()
            .unwrap()
            .query_row(
                "SELECT value FROM secrets WHERE key = 'provider'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let raw = STANDARD.decode(encoded).unwrap();
        assert_eq!(
            decrypt_raw_secret_v2(&raw, &active.key, "provider").unwrap(),
            "secret"
        );
        assert!(decrypt_raw_secret_v2(&raw, &file_key, "provider").is_err());
    }

    #[test]
    fn local_fallback_v2_secret_migrates_when_keychain_recovers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let file_store = WorkSecretStore::new(&path);
        file_store.put("provider", "fallback-secret").unwrap();
        let file_key = read_persistent_key(&path).unwrap().unwrap();

        let keychain = Arc::new(MockKeychain::default());
        let system_store = WorkSecretStore::with_mock_keychain(path, keychain);
        assert_eq!(
            system_store.get("provider").unwrap().as_deref(),
            Some("fallback-secret")
        );
        let active = system_store.master_keys.active().unwrap();
        let raw = STANDARD
            .decode(system_store.backup("provider").unwrap().encoded.unwrap())
            .unwrap();
        assert_eq!(
            decrypt_raw_secret_v2(&raw, &active.key, "provider").unwrap(),
            "fallback-secret"
        );
        assert!(decrypt_raw_secret_v2(&raw, &file_key, "provider").is_err());
    }

    #[test]
    fn ciphertext_is_bound_to_its_secret_ref() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorkSecretStore::new(temp.path().join("work.db"));
        store.put("provider:a", "secret-a").unwrap();
        let encoded = store.backup("provider:a").unwrap().encoded.unwrap();
        store.replace_raw("provider:b", encoded).unwrap();
        assert_eq!(
            store.get("provider:a").unwrap().as_deref(),
            Some("secret-a")
        );
        assert!(store.get("provider:b").is_err());
    }

    #[test]
    fn undecryptable_secret_is_preserved_until_credential_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let store = WorkSecretStore::new(&path);
        let unavailable_key = legacy_secret_key_for_host("unavailable-before-network-change");
        let encoded = insert_v1(&store, "provider", "old-secret", &unavailable_key);

        assert!(store.get("provider").is_err());
        let resolver_error = WorkSecretResolver::new(&path)
            .resolve_sync("provider")
            .unwrap_err()
            .to_string();
        assert!(resolver_error.contains("re-enter the API key or reconnect the provider"));
        assert!(read_persistent_key(&path).unwrap().is_some());
        let preserved: String = store
            .open()
            .unwrap()
            .query_row(
                "SELECT value FROM secrets WHERE key = 'provider'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(preserved, encoded);

        store.put("provider", "replacement-secret").unwrap();
        assert_eq!(
            store.get("provider").unwrap().as_deref(),
            Some("replacement-secret")
        );
    }

    #[test]
    fn persistent_key_is_reused_for_new_secrets() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let store = WorkSecretStore::new(&path);
        store.put("first", "one").unwrap();
        let first_key = read_persistent_key(&path).unwrap().unwrap();
        store.put("second", "two").unwrap();
        assert_eq!(read_persistent_key(&path).unwrap(), Some(first_key));
        assert_eq!(store.get("first").unwrap().as_deref(), Some("one"));
        assert_eq!(store.get("second").unwrap().as_deref(), Some("two"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(persistent_key_path(&path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn backup_restores_raw_ciphertext_without_decrypting_it() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorkSecretStore::new(temp.path().join("work.db"));
        let key = legacy_secret_key_for_host("unknown-host");
        let encoded = insert_v1(&store, "provider", "secret", &key);
        let backup = store.backup("provider").unwrap();
        store.put("provider", "replacement").unwrap();
        store.restore("provider", backup).unwrap();
        let restored = store.backup("provider").unwrap().encoded.unwrap();
        assert_eq!(restored, encoded);
    }

    #[test]
    #[ignore = "creates and deletes a temporary credential in the real OS keychain"]
    fn real_system_keychain_round_trip() {
        let account = format!("migration-test-{}", uuid::Uuid::new_v4());
        let entry = keyring::Entry::new("work.danmo.secrets.test", &account).unwrap();
        let key = random_secret_key();
        entry.set_password(&STANDARD.encode(key)).unwrap();
        let result = entry
            .get_password()
            .map_err(|error| SecretStoreError::Crypto(error.to_string()))
            .and_then(|encoded| decode_keychain_key(&encoded));
        entry.delete_credential().unwrap();
        assert_eq!(result.unwrap(), key);
    }

    #[test]
    fn encrypted_secret_store_round_trips_and_deletes_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorkSecretStore::new(temp.path().join("work.db"));
        store
            .put("mcp/srv/header/Authorization", "Bearer secret")
            .unwrap();
        assert_eq!(
            store
                .get("mcp/srv/header/Authorization")
                .unwrap()
                .as_deref(),
            Some("Bearer secret")
        );
        let raw_conn = Connection::open(temp.path().join("work.db")).unwrap();
        let raw: String = raw_conn
            .query_row(
                "SELECT value FROM secrets WHERE key = ?1",
                ["mcp/srv/header/Authorization"],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!raw.contains("Bearer secret"));
        store.put("mcp/other/oauth/access_token", "tok").unwrap();
        store.delete_prefix("mcp/srv/").unwrap();
        assert!(store.get("mcp/srv/header/Authorization").unwrap().is_none());
        assert_eq!(
            store
                .get("mcp/other/oauth/access_token")
                .unwrap()
                .as_deref(),
            Some("tok")
        );
        store.delete("mcp/other/oauth/access_token").unwrap();
        assert!(store.get("mcp/other/oauth/access_token").unwrap().is_none());
    }
}
