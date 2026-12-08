# Phase 2：Console Transport (ConPTY) — 完成報告

## 概要

在 `horn-transport` crate 中新增 `ConsoleTransport` 結構體，實作既有的 `Transport` trait。Windows 上透過 `windows` crate v0.58 呼叫 Win32 ConPTY API（`CreatePseudoConsole` / `ResizePseudoConsole` / `ClosePseudoConsole`）建立偽終端機；預設啟動 `cmd.exe`，使用者可選擇 `powershell.exe`。非 Windows 平台提供 stub 模組確保整個 workspace 仍可編譯測試。

---

## 新增 / 修改檔案清單

| 檔案 | 操作 | 行數 |
|------|------|------|
| `crates/horn-transport/Cargo.toml` | **修改** — 加入 `[target.'cfg(windows)'.dependencies.windows]`（v0.58，精確 feature set） | +5 |
| `crates/horn-transport/src/lib.rs` | **修改** — 新增 `ConsoleShell` / `ConsoleConfig` types、conditional module import（`console_transport_windows` / `console_transport_stub`）、public re-export、以及整合測試 | +70 |
| `crates/horn-transport/src/console_transport_stub.rs` | **修改** — 修正匯入路徑（`horn_transport::…` → `super::…`）；stub 行為不變（connect/resize 回傳 Io error） | ~5 |
| `crates/horn-transport/src/console_transport_windows.rs` | **新增** — Windows ConPTY 完整實作 | +278 |

---

## API 差異

本次實作遵循既有 `Transport` trait 合約，未引入任何新 trait 或改變現有介面。

### ConsoleShell enum（新增）
| Variant | `executable()` 回傳值 | 說明 |
|---------|----------------------|------|
| `ConsoleShell::Cmd` | `"cmd.exe"` | 預設 |
| `ConsoleShell::PowerShell` | `"powershell.exe"` | 選配 |
| `ConsoleShell::Custom(String)` | 传入的自定义路径 | 扩展能力 |

### ConsoleConfig struct（新增）
| Field | Type | Default | 說明 |
|-------|------|---------|------|
| `shell` | `ConsoleShell` | `ConsoleShell::Cmd` | 要啟動的 shell |
| `initial_cols` | `u16` | `120` | 初始寬度（字元） |
| `initial_rows` | `u16` | `40` | 初始高度（字元） |
| `codepage` | `Option<u32>` | `None` | 代碼頁（如 65001=UTF-8）；None 表示使用系統預設 |

### ConsoleTransport struct（新增）
| Method | 說明 |
|--------|------|
| `new(ConsoleConfig) -> Self` | 建立新的 ConsoleTransport 實例 |
| `resize(u16, u16) -> Result<(), TransportError>` | ConPTY 專屬：調整偽終端機大小（非 Windows 環境回傳 Io error） |

### 既有 Transport trait（未修改，完整相容）
```rust
#[async_trait::async_trait]
pub trait Transport: Send {
    async fn connect(&mut self) -> TransportResult<()>;
    async fn send(&mut self, data: &[u8]) -> TransportResult<()>;
    fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>>;
    fn disconnect(&mut self);
}
```

---

## 遇到的問題與修復

### 問題 1：匯入路徑錯誤（4 處，編譯失敗 E0432）

**症狀：** Windows 版與 stub 版都使用了 `use horn_transport::…`，但此檔案是 crate 內部的子模組而非獨立 crate。

```
error[E0432]: unresolved import `horn_transport`
```

**修復：** 改為相對路徑：
```rust
use super::connection_status::ConnectionStatus;
use super::trait_def::{Transport, TransportEvent};
use super::error::TransportError;
```

### 問題 2：`pub use ConsoleTransport` 解析失敗（E0432）

**症狀：** `#[cfg(windows)] pub use console_transport_windows::ConsoleTransport;` 和 `#[cfg(not(windows))] pub use console_transport_stub::ConsoleTransport;` 兩行分別被 compiler 條件性保留，但 `pub use ConsoleTransport;` 試圖從 lib.rs top-level 匯出，而它在此處不存在。

**修復：** 移除多餘的 `pub use ConsoleTransport;`。每個 cfg variant 各自執行其 re-export，不需要額外的 aliasing。

### 問題 3：`*mut c_void cannot be sent between threads`（E0277）

**症狀：** `HANDLE` struct 包裝著 raw pointer `*mut c_void`；將 HANDLE value move 進 closure 時，compiler 不允許 raw pointer 跨執行緒傳輸。

```
error[E0277]: `*mut c_void` cannot be sent between threads safely
```

**修復：** 先將 raw pointer 以 `usize` 副本形式取出（`usize` 是 `Copy` + `Send`），在 closure 內部再重建為 `HANDLE(raw_ptr as *mut c_void)`：

```rust
let raw_handle: usize = output_read.0 as usize;  // Copy out, before move into closure
// inside closure:
HANDLE(raw_handle as *mut core::ffi::c_void)       // Reconstruct from usize
```

---

## 關鍵設計決策

### ConPTY 生命週期模型

完整遵循 Win32 ConPTY API 的官方使用模式（參見 Microsoft 文件）：

1. **建立匿名管道** — `CreatePipe` × 2（stdin pipe + stdout pipe）
2. **啟動 PseudoConsole** — `CreatePseudoConsole(size, stdin_read, stdout_write)` — API 會自己 duplicate handles，所以我們關閉多餘的副本
3. **Spawn 子進程** — `CREATE_PROCESSW` + `STARTUPINFOEXW` 帶 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` attribute；這樣子進程就會被綁定到偽終端機
4. **非同步 I/O** — 後台 thread 對 stdout pipe 做 `ReadFile`（blocking read loop），主線程寫入 stdin pipe 的 `WriteFile`
5. **關閉流程** — `ClosePseudoConsole` + 子進程 terminate/close handle + 兩條管道 close

```
┌──────────────┐    WriteFile    ┌─────────────────┐   ReadFile    ┌──────────────┐
│   Main Thread │ ──────────────► │ Pseudo Console  │ ◄──────────── │ Output Reader│
│              │                 │                 │               │ (bg thread)  │
│              │ ◄────────────── │ stdin pipe      │               │              │
│ Write Input │     ReadFile     └─────────────────┘   WriteFile   │              │
│              │ ──────────────► │ stdout pipe     │ ─────────────► │ Data → mpsc  │
└──────────────┘                 └─────────────────┘               └──────────────┘
```

### cfg(condition) stub 模式

嚴格沿用 `SerialTransport` 的條件編譯策略：

- `#[cfg(windows)]` → `console_transport_windows`：完整 ConPTY 實作
- `#[cfg(not(windows))]` → `console_transport_stub`：stub 版（connect/resize 回傳 Io error）

這確保 macOS / Linux 開發者可以無阻礙地 build + test 整個 workspace。

### ConsoleShell enum 設計

使用 enum 而非 String，原因：
1. **類型安全**：無法傳入不存在的 shell 路徑（Custom variant 提供扩展點）
2. **可預測性**：`executable()` 方法保證回傳有效路徑
3. **UI 整合友好**：後續 UI 層可以用 enum discriminant 來顯示下拉選單

---

## Build / Test 結果

### macOS 原生 build（target: `x86_64-apple-darwin`）

```
cargo build --workspace          → exit 0 ✓
cargo test --workspace           → exit 0 ✓
```

**測試總計：38 tests，全部通過 (ok. 38 passed; 0 failed)**

| Crate | Tests | 說明 |
|-------|-------|------|
| `horn-console` | 7 | 包含新增的 ConsoleConfig / ConsoleShell 測試 + stub 行為驗證 |
| `horn-terminal` | 20 | ANSI parser / ScreenBuffer 測試（不受影響，全部通過） |
| `horn-transport` | 11 | SerialTransport (4) + ConsoleTransport (6) + port listing (1) |
| `horn-core` | 0 | — |

### Windows Cross-compile（target: `x86_64-pc-windows-gnu`）

```
RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target x86_64-pc-windows-gnu
→ exit 0 ✓
```

注意：cross-compile 僅驗證編譯成功。ConPTY API 為 Windows-only，無法在 macOS host 上實際執行測試；需要 Windows 目標機器進行功能驗證。

---

## 待辦事項（Phase 3）

| # | 項目 | 說明 |
|---|------|------|
| 1 | **Windows 原生測試** | 在真實 Windows 環境中測試 ConPTY 連線、資料收發、resize |
| 2 | **UI 串接** | 將 `ConsoleTransport` 接入 UI 層（Terminal Engine → Screen Buffer），讓使用者可以看到 shell 輸出並輸入指令 |
| 3 | **進程管理增強** | 偵測子進程退出事件（如 child process crash），發送 `TransportEvent::Error` 通知 UI |
| 4 | **Windows 版本檢測與回退** | ConPTY 只在 Windows 10 1709+ 可用；對舊版系統提供 fallback（如標準進程 + pipe I/O） |
| 5 | **Codepage 支援** | 目前 `codepage` 配置項已存入 struct，但尚未在 launch 邏輯中應用（需呼叫 `SetConsoleOutputCP`） |
| 6 | **輸入缓冲/流量控制** | 目前的 stdin write 是立即寫入；後續可加入流控以應對慢速 consumer |
