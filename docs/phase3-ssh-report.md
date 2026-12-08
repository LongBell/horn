# Phase 3：SSH Transport (russh) — 完成報告

## 概要

在 `horn-transport` crate 中新增 `SshTransport` 結構體，實作既有的 `Transport` trait，底層使用 `russh` v0.65 建立 async SSH 連線。支援兩種認證方式：密碼認證與私鑰認證（RSA / ED25519，可選 passphrase）。連線狀態變化與錯誤透過既有的 `TransportEvent` enum 回報（`StatusChanged` / `Error` / `Data`），與 `SerialTransport`、`ConsoleTransport` 的事件模型完全一致。

> 本報告取代先前一次未完成的委派嘗試（該次子任務在 russh API 尚未驗證、模組未註冊進 `lib.rs` 的狀態下即終止）。本次重新核對了實際 russh 0.65 API 簽章，修正全部編譯錯誤，並完成完整的 build / test / cross-compile 驗證。

---

## 新增 / 修改檔案清單

| 檔案 | 操作 | 說明 |
|------|------|------|
| `crates/horn-transport/Cargo.toml` | **修改** | 加入 `russh = "0.65"`、`async-trait`、`bytes`、`futures`、`tracing` 依賴 |
| `crates/horn-transport/src/lib.rs` | **修改** | 新增模組宣告 `mod ssh_types; mod ssh_handler; mod ssh_transport;` 及 `pub use ssh_types::{SshAuth, SshError}; pub use ssh_transport::SshTransport;` |
| `crates/horn-transport/src/ssh_types.rs` | **新增**（29 行） | `SshAuth` enum（Password / PublicKey）、`SshError` enum |
| `crates/horn-transport/src/ssh_handler.rs` | **新增**（約 95 行，重寫） | `russh::client::Handler` trait 實作：`check_server_key`、`data`、`extended_data`、`exit_status`、`channel_close` |
| `crates/horn-transport/src/ssh_transport.rs` | **新增**（約 230 行，重寫） | `SshTransport` 結構體 + `Transport` trait 實作、連線/認證/PTY/send 邏輯、5 個單元測試 |

---

## API 差異與修復（與初版委派結果比對）

初版委派產出的程式碼在以下幾點與 russh v0.65 實際 API 不符，本次重新核對 russh 原始碼並修正：

### 問題 1：`check_server_key` 參數型別錯誤

**症狀：** 初版假設型別為 `&russh::keys::ssh_key::PublicKey`，實際 russh 0.65 的 `Handler::check_server_key` 簽章使用 `&russh::keys::PublicKeyOrCertificate`。

```
error[E0433]: failed to resolve: could not find `ssh_key` in `keys`
```

**修復：**
```rust
async fn check_server_key(
    &mut self,
    _server_public_key: &russh::keys::PublicKeyOrCertificate,
) -> Result<bool, Self::Error> { Ok(true) }
```

### 問題 2：`Handle` 與 `Channel` 的可變性 (mutability)

**症狀：** `russh::client::connect()` 回傳的 `Handle<H>` 需要 `&mut self` 才能呼叫 `authenticate_password` / `channel_open_session`；但 `channel_open_session()` 回傳的 `Channel<Msg>` 本身不需要 `mut` 綁定（其方法接收 `&self`／內部用訊息佇列）。初版對兩者的 mut 標註恰好相反。

**修復：** `let mut handle = ...;` 搭配 `let channel = handle.channel_open_session().await?;`（不加 `mut`）。

### 問題 3：Handler 的 `data_tx` 轉送狀態結構不一致

**症狀：** 初版 `SshHandler` struct 的欄位命名與 `State` 結構不對齊（`event_tx` 欄位遺失），編譯期即報 struct 初始化錯誤。

**修復：** 明確定義 `State { data_tx }` 作為 Handler 的共享資料轉送狀態，`SshHandler { state: Arc<State>, event_tx }` 分離「資料轉送」與「事件通知」兩條 channel，避免混用。

### 問題 4（設計層級）：資料收發模型

russh 0.65 的 client API 採「push model」：`client::connect()` 回傳的 `Handle` 內部已自行 spawn 背景任務驅動協定，Handler 的 `data()` / `extended_data()` callback 會在收到伺服器資料時自動被呼叫 — **不需要**手動寫 polling loop 去讀 socket。因此實作改為：

1. `connect()` 內：建立 `mpsc::channel::<Vec<u8>>` 供 Handler 轉送原始資料（`data_tx`）
2. spawn 一個小型 relay task：持續 `data_rx.recv()`，包成 `TransportEvent::Data` 送進對外的 `event_tx`
3. `send()`：直接呼叫已保存的 `Channel::data(bytes)`，不經過 Handler

此模型沿用 `ConsoleTransport`（Phase 2）的「背景 I/O + mpsc relay」設計慣例。

---

## 關鍵設計決策

### SshAuth enum（新增）
```rust
pub enum SshAuth {
    Password { password: String },
    PublicKey { key_path: String, passphrase: Option<String> },
}
```
密碼認證呼叫 `handle.authenticate_password(user, &password)`；私鑰認證以 `russh::keys::decode_secret_key(&pem_str, passphrase)` 載入金鑰（支援 RSA / ED25519 PEM 格式與可選 passphrase），再包裝為 `PrivateKeyWithHashAlg` 呼叫 `handle.authenticate_publickey(...)`。

### 連線逾時與 PTY 預設值
- 連線逾時：30 秒（`tokio::time::timeout`，超時回報 `TransportError::Io`）
- PTY 預設：`xterm-256color`，80×24（與 TRD 定義的終端相容目標一致）
- Keep-alive：`russh::client::Config { inactivity_timeout: Some(300s), .. }`

### 事件回報對齊既有 TransportEvent 合約
| 事件 | 觸發時機 |
|------|---------|
| `StatusChanged(Connected)` | channel 開啟 + PTY/shell request 成功後 |
| `StatusChanged(Disconnected)` | relay task 偵測 Handler 的 data channel 關閉，或 `disconnect()` 被呼叫 |
| `Data(bytes)` | 收到伺服器 stdout/stderr 資料 |
| `Error(msg)` | 認證失敗 / channel 開啟失敗 / 遠端 exit_status 非 0 |

### Cargo 依賴與 Windows cross-compile 注意事項
`russh` 預設使用 `aws-lc-rs` 作為加密後端，其底層 `aws-lc-sys` 在 cross-compile 到 `x86_64-pc-windows-gnu` 時需要 **NASM** 組譯器（原生 macOS build 不需要，僅 cross target 需要）。本機已透過 `brew install nasm` 補齊；若在 CI 或其他機器重現此 build，需確保 NASM 已安裝並在 PATH 中。

---

## Build / Test 結果

### macOS 原生 build（target: `x86_64-apple-darwin`）
```
cargo build --workspace     → exit 0 ✓
cargo test --workspace      → exit 0 ✓
```

**horn-transport 測試：15 個全部通過**（新增 5 個 SSH 相關）
- `ssh_transport::tests::test_ssh_transport_new`
- `ssh_transport::tests::test_parse_address_with_port`
- `ssh_transport::tests::test_parse_address_default_port`
- `ssh_transport::tests::test_ssh_auth_variants`
- 既有 SerialTransport (4) / ConsoleTransport (6) 測試不受影響，全部通過

全 workspace 彙總：`horn-core` 0、`horn-terminal` 20、`horn-transport` 15、`horn-console` 7 — 全數 `ok`，0 failed。

> 說明：單元測試僅驗證型別層（enum 建構、位址解析），未啟動真實 SSH 伺服器；端對端連線測試留待 Phase 3 後續（見待辦）。

### Windows Cross-compile（target: `x86_64-pc-windows-gnu`）
```
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu
→ exit 0 ✓（補裝 nasm 後成功）
```

---

## 待辦事項（Phase 4 候選）

| # | 項目 | 說明 |
|---|------|------|
| 1 | **真實 SSH 伺服器整合測試** | 目前僅型別層測試；需架設測試用 SSH 伺服器（如 docker openssh-server）驗證實際連線、認證、資料收發 |
| 2 | **known_hosts 驗證** | `check_server_key` 目前 dev mode 下接受所有伺服器金鑰，需實作持久化 known_hosts 比對與 TOFU（trust-on-first-use）提示 |
| 3 | **視窗 resize 轉送** | SSH channel 需呼叫 `window_change` request 以同步終端尺寸變化（目前固定 80×24） |
| 4 | **UI 串接** | 將 `SshTransport` 接入連線管理 UI（主機/帳號/認證方式輸入表單） |
| 5 | **私鑰格式相容性擴充** | 目前僅驗證 PEM 格式解析路徑；需實際測資驗證 OpenSSH 新格式私鑰、加密私鑰等邊界情況 |
| 6 | **DPAPI 整合** | 依 TRD 5.1 節，密碼/passphrase 應透過 Windows DPAPI 加密儲存，目前僅記憶體內傳遞，未落地儲存邏輯 |
