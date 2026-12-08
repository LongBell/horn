//! SshHandler — russh `client::Handler` 實作。
//!
//! 負責：
//! - 接收 SSH 伺服器發送的資料（data/extended_data callbacks → data_tx send）。
//! - 連線中斷通知（透過 event_tx 回報 TransportEvent::Error / StatusChanged）。

use std::sync::Arc;

use tokio::sync::mpsc;

use super::connection_status::ConnectionStatus;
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
}

impl russh::client::Handler for SshHandler {
    type Error = russh::Error;

    // ── check_server_key ───────────────────────────────
    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // dev mode：接受所有伺服器金鑰。
        // TODO(Phase 4+): known_hosts 驗證。
        Ok(true)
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
