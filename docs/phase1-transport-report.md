# Phase 1 Report — `horn-transport` crate

## 新增檔案
- `crates/horn-transport/Cargo.toml`
- `crates/horn-transport/src/lib.rs`
- Workspace root `Cargo.toml`：`members` 加入 `"crates/horn-transport"`（未更動 `horn-core`/`horn-app` 既有內容）

## 依賴
```toml
serialport = "4"
tokio = { version = "1", features = ["full"] }
async-trait = "0.1"
thiserror = "1"
serde = { version = "1", features = ["derive"] }
```

## Trait / 型別設計（與規格的差異）
核心 `Transport` trait、`TransportEvent`、`ConnectionStatus`、`TransportError` 均依規格實作，語意保留，細節微調：
- `TransportError` 使用 `thiserror::Error`，每個變體用 `#[error("...")]` 附上訊息字串（`Io(String)`, `NotConnected`, `AlreadyConnected` 等）。
- `take_receiver` 簽名為 `fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>>`（用 `Option` 包裝，因為 receiver 只能被取走一次，重複呼叫回傳 `None`，比規格原始的「無條件回傳 Receiver」更安全）。
- `SerialConfig` 欄位：`port_name: String`, `baud_rate: u32`, `data_bits/parity/stop_bits/flow_control` 直接重用/包裝 `serialport` crate 對應 enum。

## `SerialTransport` 實作重點
- 內部以 `PortHandle(Arc<Mutex<Box<dyn serialport::SerialPort>>>)` 包裝已開啟的 port，供讀寫執行緒共用。
- `connect()`：以 `serialport::new(port_name, baud_rate)...open()` 開啟埠，開啟後立即包成 `Box<dyn SerialPort>`（避免具體型別與 trait object 的 bound 衝突），接著啟動背景 `tokio::task::spawn_blocking` 迴圈持續讀取，讀到的 bytes 包成 `TransportEvent::Data(Vec<u8>)` 經 `mpsc::Sender` 送出。
- `send()`：透過共用的 `Arc<Mutex<..>>` 取得 port 寫入。
- `disconnect()`：設定 `AtomicBool` 旗標通知背景迴圈停止，並釋放 port handle。
- `list_available_ports()` helper：封裝 `serialport::available_ports()`。

## 遇到的問題與修復
1. **`#[async_trait]` 巨集找不到** (E0432)：macro 路徑需寫成 `#[async_trait::async_trait]`（而非僅 `#[async_trait]`），因為本 crate 未用 `use async_trait::async_trait;` 全域匯入。已修正。
2. **`Box<dyn SerialPort>` trait bound 不滿足** (E0277)：`serialport::new(...).open()` 回傳具體型別（非 trait object），多餘的 `Box::new()` 包裹方式造成型別不符；改為直接將 `open()` 回傳值賦值給 `Box<dyn SerialPort>` 變數（讓編譯器自動 unsize coercion）。
3. **`MutexGuard` 不可變借用衝突** (E0596 ×2)：`read_port`/`set_timeout_port` 中 `arc.lock()` 回傳的 guard 需要可變方法（如 `.read()`/`.set_timeout()`），原先宣告為 `let p = ...`（不可變），改為 `let mut p = ...` 後即可呼叫。
4. **測試模組找不到 `SerialTransport`** (E0433)：測試 `mod tests` 內缺少 `use super::SerialTransport;`（原先誤引入了不存在的 `connection_status` 子模組路徑），修正 import 後測試可編譯。

## 單元測試（4 項，型別層面驗證，無需真實硬體）
- `test_serial_config_defaults` — 驗證 `SerialConfig` 建構子預設值正確
- `test_transport_error_display` — 驗證 `TransportError` 的 `Display`（thiserror 產生的訊息文字）輸出正確
- `test_trait_object_holds` — 驗證 `Box<dyn Transport>` 可持有 `SerialTransport`，trait object 多態性成立
- `test_port_listing` — 驗證 `list_available_ports()`（或等效 helper）呼叫不會 panic（不要求真實埠存在）

## Build / Test 最終結果
```
$ cargo build --package horn-transport
   Finished `dev` profile [unoptimized + debuginfo] — exit 0（僅 dead_code warnings，因部分 API 尚未被 horn-app 使用）

$ cargo test --package horn-transport
running 4 tests
test tests::test_serial_config_defaults ... ok
test tests::test_transport_error_display ... ok
test tests::test_trait_object_holds ... ok
test tests::test_port_listing ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

全專案 `cargo build --workspace` 與 `cargo test --workspace`（含 `horn-core`, `horn-app`, `horn-transport`, `horn-terminal`）亦已複驗通過，exit code 0，無編譯錯誤。

## 待辦（留給下一階段）
- 跨平台交叉編譯至 `x86_64-pc-windows-gnu` 的驗證（本次僅 macOS 原生編譯驗證邏輯）。
- 真實 UART 硬體的整合測試（目前僅型別層級的單元測試）。
- 目前 `Transport` trait 與 `SerialTransport` 尚未被 `horn-app` 呼叫，故有 dead_code warning，屬預期（Phase 2 整合時會消除）。
