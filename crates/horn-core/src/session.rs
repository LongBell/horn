//! Session profile model, persistence, and secure secret storage.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

// Re-export the error type so callers don't need to import it from internals.
#[derive(thiserror::Error, Debug)]
pub enum SecureStoreError {
    #[error("encryption failed: {0}")]
    EncryptionError(String),

    #[error("decryption failed: {0}")]
    DecryptionError(String),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    JsonError(#[from] serde_json::Error),
}

/// The kind of remote session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionKind {
    Ssh,
    Console,
    Serial,
}

// ═══════════════════════ SessionProfile ═══════════════════════

/// A single saved session / connection profile.
///
/// `encrypted_password` and `encrypted_passphrase` hold **base64-encoded** DPAPI ciphertexts — never plaintext.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionProfile {
    /// Unique session identifier (UUID v4 string).
    pub id: String,

    /// Human-readable name shown in the connection list.
    pub name: String,

    /// Connection type.
    pub kind: ConnectionKind,

    /// Hostname or IP address (`Some` for Ssh/Console, `None` for Serial).
    #[serde(default)]
    pub host: Option<String>,

    /// TCP port number (`Some` for Ssh/Console, `None` for Serial).
    #[serde(default)]
    pub port: Option<u16>,

    /// Username for SSH / console login.
    #[serde(default)]
    pub username: Option<String>,

    /// Serial port device path (e.g., `/dev/ttyUSB0`, `COM3`).
    #[serde(default)]
    pub com_port: Option<String>,

    /// Baud rate for serial connections.
    #[serde(default)]
    pub baud_rate: Option<u32>,

    /// Password encrypted with Windows DPAPI (base64-encoded ciphertext).
    /// Empty string in JSON is treated as "no password" by the UI.
    #[serde(default)]
    pub encrypted_password: Option<String>,

    /// Private key file path for SSH pubkey auth.
    #[serde(default)]
    pub private_key_path: Option<String>,

    /// Passphrase for an encrypted private key (DPAPI-encrypted, base64).
    #[serde(default)]
    pub encrypted_passphrase: Option<String>,

    /// ISO-8601 timestamp when the profile was first created.
    #[serde(default)]
    pub created_at: Option<String>,

    /// ISO-8601 timestamp of the most recent successful connection.
    #[serde(default)]
    pub last_used: Option<String>,
}

// ═══════════════════════ SessionStore ═══════════════════════

/// In-memory store backed by a JSON file on disk.
#[derive(Debug, Default)]
pub struct SessionStore {
    pub sessions: Vec<SessionProfile>,
}

impl SessionStore {
    /// Create an empty store (no session loaded from disk yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Load sessions from a JSON file.
    ///
    /// Returns an empty store if the file does not exist.
    pub fn load(path: &Path) -> Result<Self, SecureStoreError> {
        let contents = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new());
            }
            Err(e) => return Err(SecureStoreError::IoError(e)),
        };

        let data: StoreFile = serde_json::from_str(&contents)?;
        Ok(Self { sessions: data.sessions })
    }

    /// Persist all sessions as pretty-printed JSON.
    pub fn save(&self, path: &Path) -> Result<(), SecureStoreError> {
        let data = StoreFile {
            sessions: self.sessions.clone(),
        };
        let json = serde_json::to_string_pretty(&data)?;
        fs::write(path, json)?;
        Ok(())
    }

    /// Add a new profile (appends to the internal list).
    pub fn add(&mut self, profile: SessionProfile) {
        self.sessions.push(profile);
    }

    /// Remove a profile by ID. Returns `true` if the profile was found and removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|s| s.id != id);
        self.sessions.len() < before
    }

    /// Look up a profile by ID.
    pub fn find(&self, id: &str) -> Option<&SessionProfile> {
        self.sessions.iter().find(|s| s.id == id)
    }
}

// ── Internal serialisation wrapper ──────────────────────────────

/// Top-level JSON structure stored on disk.
#[derive(Serialize, Deserialize)]
struct StoreFile {
    sessions: Vec<SessionProfile>,
}

// ═══════════════════════ Tests ═══════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_json(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("horn_core_tests");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{name}.json"))
    }

    // ── SessionStore load / save ──────────────────────────────────

    #[test]
    fn test_load_nonexistent_returns_empty() {
        let p = temp_json("nonexistent");
        let store = SessionStore::load(&p).expect("load nonexistent must succeed");
        assert!(store.sessions.is_empty());
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn test_save_and_load_roundtrip() {
        let p = temp_json("roundtrip");
        let mut store = SessionStore::new();
        let uid = uuid::Uuid::new_v4().to_string();
        store.add(SessionProfile {
            id: uid.clone(),
            name: "test".into(),
            kind: ConnectionKind::Ssh,
            host: Some("localhost".into()),
            port: Some(22),
            username: Some("root".into()),
            com_port: None,
            baud_rate: None,
            encrypted_password: Some("pass123".into()),
            private_key_path: None,
            encrypted_passphrase: None,
            created_at: None,
            last_used: None,
        });
        store.save(&p).expect("save should succeed");
        let loaded = SessionStore::load(&p).expect("load should succeed");
        assert_eq!(loaded.sessions.len(), 1);
        assert_eq!(loaded.sessions[0].id, uid);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn test_add_remove_find() {
        let mut store = SessionStore::new();
        let p1 = SessionProfile {
            id: "aaa".into(),
            name: "alpha".into(),
            kind: ConnectionKind::Serial,
            host: None,
            port: None,
            username: None,
            com_port: Some("/dev/ttyUSB0".into()),
            baud_rate: Some(115200),
            encrypted_password: None,
            private_key_path: None,
            encrypted_passphrase: None,
            created_at: None,
            last_used: None,
        };
        let p2 = SessionProfile {
            id: "bbb".into(),
            name: "beta".into(),
            kind: ConnectionKind::Console,
            host: None,
            port: None,
            username: None,
            com_port: Some("COM3".into()),
            baud_rate: Some(9600),
            encrypted_password: None,
            private_key_path: None,
            encrypted_passphrase: None,
            created_at: None,
            last_used: None,
        };

        store.add(p1.clone());
        store.add(p2);

        assert_eq!(store.sessions.len(), 2);
        let found = store.find("aaa");
        assert!(found.is_some());
        assert_eq!(found.unwrap().name, "alpha");

        // Remove non-existent → false.
        assert!(!store.remove("zzz"));
        assert_eq!(store.sessions.len(), 2);

        // Remove existing → true.
        assert!(store.remove("aaa"));
        assert_eq!(store.sessions.len(), 1);
        assert!(store.find("aaa").is_none());
    }

    #[test]
    fn test_session_profile_json_empty() {
        let p = SessionProfile {
            id: "empty".into(),
            name: String::new(),
            kind: ConnectionKind::Ssh,
            host: None,
            port: None,
            username: None,
            com_port: None,
            baud_rate: None,
            encrypted_password: None,
            private_key_path: None,
            encrypted_passphrase: None,
            created_at: None,
            last_used: None,
        };
        let json = serde_json::to_string(&p).expect("json serialize should succeed");
        let back: SessionProfile = serde_json::from_str(&json).expect("round-trip failed");
        assert_eq!(back.id, "empty");
        assert_eq!(back.kind, ConnectionKind::Ssh);
    }

    #[test]
    fn test_session_profile_all_optional_fields() {
        let uid = uuid::Uuid::new_v4().to_string();
        let p = SessionProfile {
            id: uid.clone(),
            name: "full".into(),
            kind: ConnectionKind::Ssh,
            host: Some("192.168.1.10".into()),
            port: Some(2222),
            username: Some("admin".into()),
            com_port: None,
            baud_rate: None,
            encrypted_password: Some("encrypted_here".into()),
            private_key_path: Some("/home/user/.ssh/id_ed25519".into()),
            encrypted_passphrase: Some("phrase_enc".into()),
            created_at: Some("2024-06-15T10:30:00Z".into()),
            last_used: Some("2024-11-01T08:00:00Z".into()),
        };
        let json = serde_json::to_string(&p).expect("json serialize should succeed");
        let back: SessionProfile = serde_json::from_str(&json).expect("round-trip failed");
        assert_eq!(back.id, uid);
        assert_eq!(back.host, Some("192.168.1.10".into()));
        assert_eq!(back.port, Some(2222));
        assert_eq!(back.private_key_path, Some("/home/user/.ssh/id_ed25519".into()));
    }

    #[test]
    fn test_connection_kind_json_roundtrip() {
        for kind in &[ConnectionKind::Ssh, ConnectionKind::Console, ConnectionKind::Serial] {
            let p = SessionProfile {
                id: uuid::Uuid::new_v4().to_string(),
                name: "k".into(),
                kind: *kind,
                host: None,
                port: None,
                username: None,
                com_port: None,
                baud_rate: None,
                encrypted_password: None,
                private_key_path: None,
                encrypted_passphrase: None,
                created_at: None,
                last_used: None,
            };
            let json = serde_json::to_string(&p).expect("kind json failed");
            let back: SessionProfile = serde_json::from_str(&json).expect("kind round-trip failed");
            assert_eq!(back.kind, *kind, "kind roundtrip mismatch for {kind:?}");
        }
    }

    #[test]
    fn test_empty_file_load() {
        let p = temp_json("empty_file");
        // Write empty file.
        let mut f = fs::File::create(&p).expect("create tmp file");
        let _ = f.write_all(b"");
        let result = SessionStore::load(&p);
        assert!(result.is_err()); // empty file is not valid JSON → error
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn test_empty_array_load() {
        let p = temp_json("empty_array");
        let mut f = fs::File::create(&p).expect("create tmp file");
        let _ = f.write_all(br#"{"sessions": []}"#);
        let store = SessionStore::load(&p).expect("load empty array should succeed");
        assert!(store.sessions.is_empty());
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn test_unprotect_invalid_base64_fails() {
        // Stub only: invalid base64 must error on decode.
        let result = crate::unprotect_secret("!!!not-valid-base64@@@");
        assert!(result.is_err(), "unprotect of garbage must fail");
    }
}
