# Horn

免安裝（Portable / Green Software）Windows 終端機軟體，使用 Rust + egui 開發，整合 **SSH**、**Console (ConPTY)**、**UART (序列埠)** 三種傳輸方式，並支援巨集 (Macro) 與多分頁 Session 管理。

## 特色

- **免安裝 / 綠色軟體**：單一靜態連結 `horn.exe`，無需安裝、無外部 DLL 依賴（不含 MinGW runtime）、**不寫入 Windows Registry**，所有設定、Log、暫存檔皆使用相對於 exe 的相對路徑。
- **多種連線方式**：
  - SSH（基於 `russh`，支援 known_hosts + TOFU 主機金鑰驗證）
  - Console / ConPTY（Windows 虛擬終端機，用於本機 shell）
  - UART（序列埠，用於嵌入式裝置除錯）
- **xterm-256color 相容**：支援 256 色、24-bit true color、粗體/底線/反白、alternate screen、bracketed paste、滑鼠回報模式、DECSCUSR 游標樣式。
- **巨集引擎**：可記錄/編輯/重放常用指令序列。
- **密碼安全儲存**：使用 Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`) 加密，非明文、非 Registry。
- **高 DPI 支援**：自動適應 125% / 150% / 200% 縮放。
- **跨平台開發**：可在 macOS 上直接 cross-compile 至 `x86_64-pc-windows-gnu`，不依賴 Windows 實體機或 VM。

## 架構

Rust workspace，分為以下 crates：

| Crate | 說明 |
|---|---|
| `horn-core` | Session 管理、DPAPI 密碼儲存 |
| `horn-transport` | 傳輸層抽象：UART / SSH / Console 共用介面 |
| `horn-terminal` | ANSI/VT 終端機解析與螢幕緩衝區（AnsiParser / ScreenBuffer） |
| `horn-console` | Windows ConPTY 傳輸實作 |
| `horn-macro` | 巨集錄製/編輯/重放引擎 |
| `horn-app` | egui 主程式（UI、SessionPanel、MacroPanel、Terminal 渲染） |

開發排程：UART → Console (ConPTY) → SSH → Macro / Session UI，詳見 [`docs/PROGRESS.md`](docs/PROGRESS.md)。

## 下載

前往 [Releases](https://github.com/LongBell/horn/releases) 下載最新的 `horn.exe`，下載後可直接在 Windows 上執行，無需安裝。

## 從原始碼建置

### 原生編譯（Windows）

```bash
cargo build --release --package horn-app
```

### 從 macOS 交叉編譯至 Windows

```bash
rustup target add x86_64-pc-windows-gnu
brew install mingw-w64 nasm   # SSH (russh) 依賴需要 nasm

RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu --package horn-app
```

產出位於 `target/x86_64-pc-windows-gnu/release/horn.exe`，單一靜態連結檔案，不依賴 MinGW runtime DLL。

## 測試

```bash
cargo test --workspace
```

## 授權

MIT License
