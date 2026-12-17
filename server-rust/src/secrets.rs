use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, AeadCore, OsRng};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use agent_provider::SecretResolver;
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use danmo_agent::AgentError;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

pub struct WorkSecretResolver {
    db_path: PathBuf,
}
impl WorkSecretResolver {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }
    pub fn resolve_sync(&self, secret_ref: &str) -> Result<String, AgentError> {
        let id = secret_ref
            .strip_prefix("llm_config:")
            .ok_or_else(|| AgentError::Provider("secret_ref must use llm_config:<id>".into()))?;
        if id.is_empty() {
            return Err(AgentError::Provider("llm_config id is required".into()));
        }
        let conn =
            Connection::open_with_flags(&self.db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|error| {
                    AgentError::Provider(format!("open work secret store: {error}"))
                })?;
        conn.query_row(
            "SELECT api_key FROM llm_configs WHERE id = ?1",
            params![id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| AgentError::Provider(format!("read work secret: {error}")))?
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

const SECRET_NONCE_LEN: usize = 12;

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

/// Encrypted work.db secret store compatible with the Go `secrets` table
/// (AES-256-GCM, base64(nonce || ciphertext), key derived from WORK_SECRET_KEY or machine+home).
#[derive(Clone)]
pub struct WorkSecretStore {
    db_path: PathBuf,
}

impl WorkSecretStore {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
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

    pub fn put(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
        let encrypted = encrypt_secret(value)?;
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
        let conn = self.open()?;
        let encoded: Option<String> = conn
            .query_row("SELECT value FROM secrets WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        encoded.map(|value| decrypt_secret(&value)).transpose()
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
}

fn derive_secret_key() -> [u8; 32] {
    let seed = std::env::var("WORK_SECRET_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_default();
            format!("danmo-work|{}|{}", machine_hostname(), home)
        });
    let digest = Sha256::digest(seed.as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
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

fn encrypt_secret(plain: &str) -> Result<String, SecretStoreError> {
    let key = derive_secret_key();
    let cipher = Aes256Gcm::new_from_slice(&key)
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

fn decrypt_secret(encoded: &str) -> Result<String, SecretStoreError> {
    let raw = STANDARD.decode(encoded)?;
    if raw.len() < SECRET_NONCE_LEN {
        return Err(SecretStoreError::Crypto("ciphertext too short".into()));
    }
    let key = derive_secret_key();
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    let nonce = Nonce::from_slice(&raw[..SECRET_NONCE_LEN]);
    let plaintext = cipher
        .decrypt(nonce, &raw[SECRET_NONCE_LEN..])
        .map_err(|error| SecretStoreError::Crypto(error.to_string()))?;
    String::from_utf8(plaintext).map_err(|error| SecretStoreError::Crypto(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolves_existing_llm_config_secret_without_persisting_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("work.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE llm_configs (id TEXT PRIMARY KEY, api_key TEXT NOT NULL);\nINSERT INTO llm_configs VALUES ('llm-deepseek', 'secret-value');",
        )
        .unwrap();
        drop(conn);
        let resolver = WorkSecretResolver::new(&path);
        assert_eq!(
            resolver
                .resolve("default", "llm_config:llm-deepseek")
                .await
                .unwrap(),
            "secret-value"
        );
        assert!(resolver
            .resolve("default", "secret/deepseek")
            .await
            .is_err());
        assert!(resolver
            .resolve("default", "llm_config:missing")
            .await
            .is_err());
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
