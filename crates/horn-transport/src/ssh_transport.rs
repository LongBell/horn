//! SshTransport — 基於 russh 的 async SSH Transport 實作。
//!
//! ## 連線流程 (connect)
//! 1. `russh::client::connect()` 建立連線並回傳 `Handle`（內部已有背景任務驅動協定）。
//! 2. 執行認證（密碼 / 私鑰）。
//! 3. 開啟 SSH channel，request PTY + shell。
//! 4. spawn 一個小型 relay task，把 Handler 收到的資料 (data_tx) 轉送成
//!    `TransportEvent::Data`，透過 take_receiver() 的 channel 送達呼叫端。
//!
//! ## 發送資料 (send)
//! 直接透過已開啟的 `Channel::data()` 寫入 bytes。

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex};

use super::connection_status::ConnectionStatus;
use super::error::{TransportError, TransportResult};
use super::ssh_known_hosts::{default_known_hosts_path, KnownHostsStore};
use super::trait_def::{Transport, TransportEvent};
use crate::ssh_handler::{SshHandler, State};
use crate::ssh_types::SshAuth;

/// SSH 連線逾時（秒）。
const SSH_CONNECT_TIMEOUT_SECS: u64 = 30;
/// PTY 預設尺寸。
const PTY_COLS: u32 = 80;
const PTY_ROWS: u32 = 24;

type SshChannel = russh::Channel<russh::client::Msg>;

/// SSH transport 實作。
pub struct SshTransport {
    server_address: String,
    username: String,
    auth: SshAuth,
    connected: std::sync::atomic::AtomicBool,
    receiver: Option<mpsc::Receiver<TransportEvent>>,
    event_tx: mpsc::Sender<TransportEvent>,
    /// 連線建立後的 SSH channel（給 send() 用）。
    channel: Arc<Mutex<Option<SshChannel>>>,
}

impl SshTransport {
    /// 建立新的 SSH transport（尚未連線）。
    pub fn new(server_address: String, username: String, auth: SshAuth) -> Self {
        let (event_tx, receiver) = mpsc::channel::<TransportEvent>(256);
        SshTransport {
            server_address,
            username,
            auth,
            connected: std::sync::atomic::AtomicBool::new(false),
            receiver: Some(receiver),
            event_tx,
            channel: Arc::new(Mutex::new(None)),
        }
    }

    async fn do_connect(&self) -> Result<(), TransportError> {
        let (host, port) = parse_address(&self.server_address);
        let username = self.username.clone();
        let auth = self.auth.clone();
        let event_tx = self.event_tx.clone();

        // Handler 內部收到的資料透過這個 channel 轉送。
        let (data_tx, mut data_rx) = mpsc::channel::<Vec<u8>>(1024);
        let known_hosts = Arc::new(Mutex::new(KnownHostsStore::load(default_known_hosts_path())));
        let handler = SshHandler {
            state: Arc::new(State { data_tx }),
            event_tx: event_tx.clone(),
            host: host.clone(),
            port,
            known_hosts,
        };

        let client_config = Arc::new(russh::client::Config {
            inactivity_timeout: Some(Duration::from_secs(300)),
            ..Default::default()
        });

        let mut handle = tokio::time::timeout(
            Duration::from_secs(SSH_CONNECT_TIMEOUT_SECS),
            russh::client::connect(client_config, (host.as_str(), port), handler),
        )
        .await
        .map_err(|_| TransportError::Io("SSH connect timeout".into()))?
        .map_err(|e| TransportError::Io(format!("SSH connect failed: {e}")))?;

        // ── 認證 ──
        let auth_ok = match &auth {
            SshAuth::Password { password } => handle
                .authenticate_password(&username, password)
                .await
                .map_err(|e| TransportError::Io(format!("auth error: {e}")))?
                .success(),
            SshAuth::PublicKey { key_path, passphrase } => {
                let key_str = std::fs::read_to_string(key_path)
                    .map_err(|e| TransportError::Io(format!("key load failed: {e}")))?;
                let key_pair = russh::keys::decode_secret_key(&key_str, passphrase.as_deref())
                    .map_err(|e| TransportError::Io(format!("key decode failed: {e}")))?;
                let key_with_hash =
                    russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key_pair), None);
                handle
                    .authenticate_publickey(&username, key_with_hash)
                    .await
                    .map_err(|e| TransportError::Io(format!("auth error: {e}")))?
                    .success()
            }
        };

        if !auth_ok {
            let _ = event_tx.send(TransportEvent::Error("SSH authentication failed".into())).await;
            return Err(TransportError::Io("SSH authentication failed".into()));
        }

        // ── 開啟 channel + PTY + shell ──
        let channel = handle
            .channel_open_session()
            .await
            .map_err(|e| TransportError::Io(format!("channel open failed: {e}")))?;

        channel
            .request_pty(false, "xterm-256color", PTY_COLS, PTY_ROWS, 0, 0, &[])
            .await
            .map_err(|e| TransportError::Io(format!("pty request failed: {e}")))?;

        channel
            .request_shell(false)
            .await
            .map_err(|e| TransportError::Io(format!("shell request failed: {e}")))?;

        {
            let mut guard = self.channel.lock().await;
            *guard = Some(channel);
        }

        let _ = event_tx.send(TransportEvent::StatusChanged(ConnectionStatus::Connected)).await;

        // ── relay task：handler data_rx → event_tx ──
        tokio::spawn(async move {
            while let Some(data) = data_rx.recv().await {
                if data.is_empty() {
                    continue;
                }
                if event_tx.send(TransportEvent::Data(data)).await.is_err() {
                    break;
                }
            }
            let _ = event_tx
                .send(TransportEvent::StatusChanged(ConnectionStatus::Disconnected))
                .await;
        });

        Ok(())
    }

    async fn do_send(&self, data: &[u8]) -> Result<(), TransportError> {
        let mut guard = self.channel.lock().await;
        match guard.as_mut() {
            Some(channel) => channel
                .data(data)
                .await
                .map_err(|e| TransportError::Io(format!("ssh send failed: {e}"))),
            None => Err(TransportError::NotConnected),
        }
    }
}

#[async_trait::async_trait]
impl Transport for SshTransport {
    async fn connect(&mut self) -> TransportResult<()> {
        if self.connected.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::AlreadyConnected);
        }
        self.do_connect().await?;
        self.connected.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn send(&mut self, data: &[u8]) -> TransportResult<()> {
        if !self.connected.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::NotConnected);
        }
        self.do_send(data).await
    }

    fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>> {
        self.receiver.take()
    }

    fn disconnect(&mut self) {
        let was_connected = self.connected.swap(false, std::sync::atomic::Ordering::SeqCst);
        if was_connected {
            let _ = self
                .event_tx
                .try_send(TransportEvent::StatusChanged(ConnectionStatus::Disconnected));
        }
    }
}

fn parse_address(addr: &str) -> (String, u16) {
    if let Some(colon) = addr.rfind(':') {
        let host = addr[..colon].to_string();
        let port = addr[colon + 1..].parse::<u16>().unwrap_or(22);
        (host, port)
    } else {
        (addr.to_string(), 22)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ssh_transport_new() {
        let auth = SshAuth::Password { password: "test".into() };
        let t = SshTransport::new("localhost:22".into(), "user".into(), auth);
        assert!(!t.connected.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn test_parse_address_with_port() {
        let (host, port) = parse_address("192.168.1.1:2222");
        assert_eq!(host, "192.168.1.1");
        assert_eq!(port, 2222);
    }

    #[test]
    fn test_parse_address_default_port() {
        let (host, port) = parse_address("example.com");
        assert_eq!(host, "example.com");
        assert_eq!(port, 22);
    }

    #[test]
    fn test_ssh_auth_variants() {
        let p = SshAuth::Password { password: "x".into() };
        let k = SshAuth::PublicKey { key_path: "/tmp/id_ed25519".into(), passphrase: None };
        match p {
            SshAuth::Password { .. } => {}
            _ => panic!("expected Password variant"),
        }
        match k {
            SshAuth::PublicKey { .. } => {}
            _ => panic!("expected PublicKey variant"),
        }
    }
}
