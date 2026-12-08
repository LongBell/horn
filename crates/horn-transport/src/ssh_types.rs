//! SSH 專屬類型：認證方法、錯誤。

use serde::{Deserialize, Serialize};

/// SSH 認證方法（密碼 / 私鑰）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SshAuth {
    /// 密碼驗證
    Password { password: String },
    /// 私鑰驗證（RSA / ED25519，可含 passphrase）
    PublicKey { key_path: String, passphrase: Option<String> },
}

/// SSH 連線錯誤。
#[derive(thiserror::Error, Debug)]
pub enum SshError {
    #[error("auth failed: {0}")]
    AuthFailure(String),
    #[error("key load error: {0}")]
    KeyLoad(String),
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    #[error("channel open error: {0}")]
    ChannelOpen(String),
    #[error("send error: {0}")]
    Send(String),
    #[error("internal error: {0}")]
    Internal(String),
}
