//! SshChannel — SSH 通道的讀寫介面。
//!
//! 由 `Transport::open_channel` 傳回，代表一個已建立的 interactive PTY shell。
//! 透過 internal async mpsc channel 接收來自 SSH event loop 的資料。

use tokio::sync::mpsc;

use super::ssh_types::{SshChannelData, SshDisconnectReason};

/// SSH 通道 handle（實現 TransportChannel trait）。
#[derive(Clone)]
pub struct SshChannel {
    /// 向內發送資料到 SSH event loop（event loop → channel reader）。
    sender: mpsc::Sender<SshChannelData>,
    /// SshTransport 內部 handle（用於關閉連線）。
    transport_handle: Option<super::ssh_transport::SshHandle>,
}

impl SshChannel {
    pub fn new(
        sender: mpsc::Sender<SshChannelData>,
        handle: super::ssh_transport::SshHandle,
    ) -> Self {
        SshChannel {
            sender,
            transport_handle: Some(handle),
        }
    }

    /// 傳送資料到遠端 SSH shell。
    pub async fn send(&self, data: &[u8]) -> super::super::TransportResult<()> {
        let msg = SshChannelData {
            data: data.to_vec(),
            extended_data: None,
        };
        self.sender
            .send(msg)
            .await
            .map_err(|e| super::super::TransportError::SendFailed(format!("channel send: {}", e)))
    }

    /// 傳送 EOF 到遠端 SSH shell。
    pub async fn send_eof(&mut self) -> super::super::TransportResult<()> {
        let msg = SshChannelData {
            data: Vec::new(),
            extended_data: Some(0), // 特殊標記 EOF
        };
        self.sender
            .send(msg)
            .await
            .map_err(|e| super::super::TransportError::SendFailed(format!("channel eof: {}", e)))
    }

    /// 檢查是否有可用的輸入資料。
    pub fn has_pending_data(&self) -> bool {
        !self.sender.is_closed()
    }

    /// 非同步接收輸入資料，超時後回傳 Timeout。
    pub async fn recv(&mut self, timeout_ms: u64) -> super::super::TransportResult<Vec<u8>> {
        // 這實際上是透過 transport_handle.recv_data() 實現
        if let Some(ref handle) = self.transport_handle {
            return handle.recv_data(timeout_ms).await;
        }
        Err(super::super::TransportError::Disconnected { reason: "channel closed" })
    }

    /// 關閉 SSH 通道（發送 EOF，不斷開整體連線）。
    pub async fn close(&mut self) -> super::super::TransportResult<()> {
        if let Some(ref handle) = self.transport_handle {
            handle.channel_close().await?;
        }
        Ok(())
    }

    /// 關閉整個 SSH 連線（包含 transport_handle）。
    pub async fn disconnect(&mut self) -> super::super::TransportResult<()> {
        let handle = self.transport_handle.take();
        if let Some(h) = handle {
            h.disconnect().await?;
        }
        Ok(())
    }

    /// 檢查是否仍有有效的 transport handle。
    pub fn is_open(&self) -> bool {
        self.transport_handle.is_some() && !self.sender.is_closed()
    }

    /// 取得通道關閉原因（僅供內部使用）。
    pub fn reason(&self, reason_code: SshDisconnectReason) -> String {
        format!("ssh channel closed: {}", reason_code)
    }
}
