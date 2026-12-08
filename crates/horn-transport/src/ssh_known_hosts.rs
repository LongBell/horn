//! SSH known_hosts 儲存機制 — 綠色軟體原則：不寫 Registry、不依賴系統
//! `~/.ssh/known_hosts`，改用相對於 exe 的路徑（例如 `./config/known_hosts.json`）。
//!
//! 檔案格式為自訂 JSON 陣列，每筆記錄含 host、port、key algorithm、
//! fingerprint（`SHA256:...` 格式字串，由 `ssh_key::PublicKey::fingerprint()` 產生）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 單筆已信任的主機金鑰記錄。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostEntry {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
}

/// known_hosts 儲存區：載入／查詢／信任並寫回磁碟。
#[derive(Debug, Default)]
pub struct KnownHostsStore {
    entries: Vec<KnownHostEntry>,
    path: PathBuf,
}

impl KnownHostsStore {
    /// 從指定路徑載入 known_hosts；檔案不存在或內容無法解析時回傳空的儲存區
    /// （不視為錯誤 — 等同於「尚未信任任何主機」）。
    pub fn load<P: AsRef<Path>>(path: P) -> Self {
        let path = path.as_ref().to_path_buf();
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<KnownHostEntry>>(&s).ok())
            .unwrap_or_default();
        KnownHostsStore { entries, path }
    }

    /// 寫回磁碟（自動建立父目錄）。
    pub fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(&self.entries)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(&self.path, json)
    }

    /// 查詢 host:port 是否已有信任記錄。
    pub fn lookup(&self, host: &str, port: u16) -> Option<&KnownHostEntry> {
        self.entries.iter().find(|e| e.host == host && e.port == port)
    }

    /// 新增（或更新）一筆信任記錄，並立即寫回磁碟。
    pub fn trust(
        &mut self,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
    ) -> std::io::Result<()> {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.host == host && e.port == port)
        {
            existing.algorithm = algorithm.to_string();
            existing.fingerprint = fingerprint.to_string();
        } else {
            self.entries.push(KnownHostEntry {
                host: host.to_string(),
                port,
                algorithm: algorithm.to_string(),
                fingerprint: fingerprint.to_string(),
            });
        }
        self.save()
    }

    /// 目前已儲存的記錄數（測試用）。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 預設 known_hosts 檔案路徑（相對於目前工作目錄，符合綠色軟體原則）。
pub fn default_known_hosts_path() -> PathBuf {
    PathBuf::from("./config/known_hosts.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("horn_known_hosts_test_{name}_{}.json", std::process::id()))
    }

    #[test]
    fn test_load_missing_file_returns_empty() {
        let store = KnownHostsStore::load(temp_path("missing_nonexistent_xyz"));
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn test_trust_then_lookup_roundtrip() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        let mut store = KnownHostsStore::load(&path);
        store
            .trust("example.com", 22, "ssh-ed25519", "SHA256:abc123")
            .expect("trust should succeed");

        let found = store.lookup("example.com", 22).expect("entry should exist");
        assert_eq!(found.algorithm, "ssh-ed25519");
        assert_eq!(found.fingerprint, "SHA256:abc123");

        // Reload from disk to confirm persistence.
        let reloaded = KnownHostsStore::load(&path);
        let found2 = reloaded.lookup("example.com", 22).expect("entry should persist");
        assert_eq!(found2.fingerprint, "SHA256:abc123");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_lookup_unknown_host_returns_none() {
        let path = temp_path("unknown_host");
        let _ = std::fs::remove_file(&path);
        let store = KnownHostsStore::load(&path);
        assert!(store.lookup("nowhere.example", 22).is_none());
    }

    #[test]
    fn test_trust_updates_existing_entry() {
        let path = temp_path("update");
        let _ = std::fs::remove_file(&path);
        let mut store = KnownHostsStore::load(&path);
        store.trust("host1", 22, "ssh-ed25519", "SHA256:old").unwrap();
        store.trust("host1", 22, "ssh-rsa", "SHA256:new").unwrap();
        assert_eq!(store.len(), 1);
        let found = store.lookup("host1", 22).unwrap();
        assert_eq!(found.algorithm, "ssh-rsa");
        assert_eq!(found.fingerprint, "SHA256:new");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_default_known_hosts_path_is_relative() {
        let p = default_known_hosts_path();
        assert!(!p.is_absolute());
        assert!(p.to_string_lossy().contains("known_hosts.json"));
    }
}
