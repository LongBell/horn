//! SshHandler — russh `client::Handler` 實作。
//!
//! 負責：
//! - 接收 SSH 伺服器發送的資料（data/extended_data callbacks → data_tx send）。
//! - 連線中斷通知（透過 event_tx 回報 TransportEvent::Error / StatusChanged）。
//! - 主機金鑰驗證（known_hosts / TOFU — Phase 6）。

use std::sync::Arc;

use russh::keys::PublicKeyOrCertificate;
use russh::keys::ssh_key::HashAlg;
use tokio::sync::{mpsc, Mutex};

use super::connection_status::ConnectionStatus;
use super::ssh_known_hosts::KnownHostsStore;
use super::trait_def::TransportEvent;

// ============================================================
// SshHandler — russh client::Handler trait 實作
// ============================================================

/// Handler 共享狀態（可 Clone，內部用 Arc）。
pub struct State {
    /// 發送 SSH 資料到 horn-terminal（via TransportEvent::Data relay）。
    pub data_tx: mpsc::Sender<Vec<u8>>,
}

/// SSH Handler 結構體。
#[derive(Clone)]
pub struct SshHandler {
    /// Handler 狀態（含資料發送器）。
    pub state: Arc<State>,
    /// 事件回報 channel（錯誤 / 斷線通知）。
    pub event_tx: mpsc::Sender<TransportEvent>,
    /// 目標主機名稱（用於 known_hosts 比對與事件回報）。
    pub host: String,
    /// 目標連接埠。
    pub port: u16,
    /// known_hosts 儲存區（跨連線共享，TOFU 信任後立即寫回磁碟）。
    pub known_hosts: Arc<Mutex<KnownHostsStore>>,
}

/// 從伺服器送來的公鑰/憑證中萃取 (algorithm, fingerprint) 摘要字串。
fn describe_key(key: &PublicKeyOrCertificate) -> (String, String) {
    match key {
        PublicKeyOrCertificate::PublicKey { key, .. } => (
            key.algorithm().to_string(),
            key.fingerprint(HashAlg::Sha256).to_string(),
        ),
        PublicKeyOrCertificate::Certificate(cert) => {
            let key_data = cert.public_key();
            (
                key_data.algorithm().to_string(),
                key_data.fingerprint(HashAlg::Sha256).to_string(),
            )
        }
    }
}

impl russh::client::Handler for SshHandler {
    type Error = russh::Error;

    // ── check_server_key ───────────────────────────────
    //
    // Known-hosts / TOFU（Trust On First Use）驗證：
    // - 已信任且 fingerprint 相符 → 接受。
    // - 已信任但 fingerprint 不符 → 一律拒絕（可能 MITM），回報 Error。
    // - 尚未信任 → 回報 HostKeyUnknown；若環境變數
    //   `HORN_SSH_TOFU_ACCEPT=1` 則自動信任並寫入 known_hosts，
    //   否則拒絕連線並回報 Error。
    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (algorithm, fingerprint) = describe_key(server_public_key);
        let host = self.host.clone();
        let port = self.port;

        let existing = {
            let store = self.known_hosts.lock().await;
            store.lookup(&host, port).cloned()
        };

        if let Some(entry) = existing {
            if entry.fingerprint == fingerprint {
                return Ok(true);
            }
            let _ = self
                .event_tx
                .send(TransportEvent::Error(format!(
                    "SSH host key mismatch for {host}:{port} — possible MITM! expected {} got {}",
                    entry.fingerprint, fingerprint
                )))
                .await;
            return Ok(false);
        }

        // TOFU: 第一次見到此主機的金鑰。
        let _ = self
            .event_tx
            .send(TransportEvent::HostKeyUnknown {
                host: host.clone(),
                port,
                fingerprint: fingerprint.clone(),
            })
            .await;

        let auto_accept = std::env::var("HORN_SSH_TOFU_ACCEPT").map(|v| v == "1").unwrap_or(false);
        if auto_accept {
            let mut store = self.known_hosts.lock().await;
            if let Err(e) = store.trust(&host, port, &algorithm, &fingerprint) {
                let _ = self
                    .event_tx
                    .send(TransportEvent::Error(format!(
                        "failed to persist known_hosts entry for {host}:{port}: {e}"
                    )))
                    .await;
            }
            Ok(true)
        } else {
            let _ = self
                .event_tx
                .send(TransportEvent::Error(format!(
                    "unknown SSH host key for {host}:{port} (fingerprint {fingerprint}) — connection rejected (set HORN_SSH_TOFU_ACCEPT=1 to trust)"
                )))
                .await;
            Ok(false)
        }
    }

    // ── data (normal channel output) ───────────────────
    async fn data(
        &mut self,
        _channel: russh::ChannelId,
        data: &[u8],
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.state.data_tx.send(data.to_vec()).await;
        Ok(())
    }

    // ── extended_data (stderr) ──────────────────────────
    async fn extended_data(
        &mut self,
        _channel: russh::ChannelId,
        _ext: u32,
        data: &[u8],
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.state.data_tx.send(data.to_vec()).await;
        Ok(())
    }

    // ── exit_status ──────────────────────────────────────
    async fn exit_status(
        &mut self,
        _channel: russh::ChannelId,
        exit_status: u32,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let _ = self
            .event_tx
            .send(TransportEvent::Error(format!("remote exited with status {exit_status}")))
            .await;
        Ok(())
    }

    // ── channel_close / channel_eof → treat as disconnect hint ──
    async fn channel_close(
        &mut self,
        _channel: russh::ChannelId,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let _ = self
            .event_tx
            .send(TransportEvent::StatusChanged(ConnectionStatus::Disconnected))
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::client::Handler as _;

    fn make_handler(host: &str, port: u16, store: KnownHostsStore) -> (SshHandler, mpsc::Receiver<TransportEvent>, mpsc::Receiver<Vec<u8>>) {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (data_tx, data_rx) = mpsc::channel(16);
        let handler = SshHandler {
            state: Arc::new(State { data_tx }),
            event_tx,
            host: host.to_string(),
            port,
            known_hosts: Arc::new(Mutex::new(store)),
        };
        (handler, event_rx, data_rx)
    }

    #[tokio::test]
    async fn test_already_trusted_matching_fingerprint_accepts() {
        let path = std::env::temp_dir().join(format!("horn_ssh_handler_trust_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = KnownHostsStore::load(&path);
        // Fingerprint matches the test ed25519 key generated below.
        let test_key = test_ed25519_pubkey_or_cert();
        let (algorithm, fingerprint) = describe_key(&test_key);
        store.trust("trusted.example", 22, &algorithm, &fingerprint).unwrap();

        let (mut handler, mut event_rx, _data_rx) = make_handler("trusted.example", 22, store);
        let ok = handler.check_server_key(&test_key).await.unwrap();
        assert!(ok);
        assert!(event_rx.try_recv().is_err(), "no event expected on clean match");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn test_mismatched_fingerprint_rejects() {
        let path = std::env::temp_dir().join(format!("horn_ssh_handler_mismatch_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = KnownHostsStore::load(&path);
        store
            .trust("mismatch.example", 22, "ssh-ed25519", "SHA256:not-the-real-one")
            .unwrap();

        let (mut handler, mut event_rx, _data_rx) = make_handler("mismatch.example", 22, store);
        let test_key = test_ed25519_pubkey_or_cert();
        let ok = handler.check_server_key(&test_key).await.unwrap();
        assert!(!ok);
        let evt = event_rx.try_recv().expect("expected a mismatch error event");
        match evt {
            TransportEvent::Error(msg) => assert!(msg.contains("mismatch") || msg.contains("MITM")),
            other => panic!("unexpected event: {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
    }

    /// `HORN_SSH_TOFU_ACCEPT` 是 process 共享的環境變數；兩個 TOFU 測試並行執行時
    /// 若各自設定/清除會互相干擾，因此用這個 Mutex 序列化它們，避免 flaky 測試。
    static TOFU_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[tokio::test]
    async fn test_tofu_mode_unknown_host_rejects_without_env() {
        let _guard = TOFU_ENV_LOCK.lock().unwrap();
        std::env::remove_var("HORN_SSH_TOFU_ACCEPT");
        let path = std::env::temp_dir().join(format!("horn_ssh_handler_tofu_reject_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = KnownHostsStore::load(&path);

        let (mut handler, mut event_rx, _data_rx) = make_handler("unknown.example", 22, store);
        let test_key = test_ed25519_pubkey_or_cert();
        let ok = handler.check_server_key(&test_key).await.unwrap();
        assert!(!ok);

        // First event is HostKeyUnknown, second is the rejection Error.
        let first = event_rx.try_recv().expect("expected HostKeyUnknown event");
        assert!(matches!(first, TransportEvent::HostKeyUnknown { .. }));
        let second = event_rx.try_recv().expect("expected rejection Error event");
        assert!(matches!(second, TransportEvent::Error(_)));
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn test_tofu_mode_accepts_and_persists_when_env_set() {
        let _guard = TOFU_ENV_LOCK.lock().unwrap();
        std::env::set_var("HORN_SSH_TOFU_ACCEPT", "1");
        let path = std::env::temp_dir().join(format!("horn_ssh_handler_tofu_accept_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = KnownHostsStore::load(&path);

        let (mut handler, mut event_rx, _data_rx) = make_handler("new.example", 2222, store);
        let known_hosts = handler.known_hosts.clone();
        let test_key = test_ed25519_pubkey_or_cert();
        let ok = handler.check_server_key(&test_key).await.unwrap();
        assert!(ok);

        let first = event_rx.try_recv().expect("expected HostKeyUnknown event");
        assert!(matches!(first, TransportEvent::HostKeyUnknown { .. }));

        let locked = known_hosts.lock().await;
        let entry = locked.lookup("new.example", 2222).expect("entry should now be trusted");
        assert_eq!(entry.algorithm, "ssh-ed25519");

        std::env::remove_var("HORN_SSH_TOFU_ACCEPT");
        let _ = std::fs::remove_file(&path);
    }

    /// 產生一個固定的 ed25519 測試金鑰，用於單元測試的 fingerprint 比對。
    fn test_ed25519_pubkey_or_cert() -> PublicKeyOrCertificate {
        use russh::keys::ssh_key::public::{Ed25519PublicKey, KeyData};
        use russh::keys::ssh_key::PublicKey;

        // Deterministic 32-byte "public key" bytes → deterministic fingerprint
        // across test runs (doesn't need to be a real curve point for this test).
        let bytes = [7u8; 32];
        let key_data = KeyData::Ed25519(Ed25519PublicKey(bytes));
        let key = PublicKey::from(key_data);
        PublicKeyOrCertificate::PublicKey { key, hash_alg: None }
    }
}
