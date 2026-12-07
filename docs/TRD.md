# Horn 技術規格書 (Technical Requirements Document)

- 專案名稱:**Horn**
- 類別:Windows 多協定終端機軟體(SSH / Console / UART)
- 文件版本:v0.3
- 狀態:**規格已確認,可進入 Phase 0 開發**(技術選型 Rust,第 8 章 7 項決策已全數確認,見第 8 章)

---

## 1. 專案概述

### 1.1 目的
Horn 是一款在 Windows 上執行的終端機工具,整合三種連線型態於單一介面:

1. **SSH 終端**:連線遠端 Linux/網路設備
2. **Console 終端**:本機 Shell(cmd / PowerShell)嵌入視窗
3. **UART 終端**:序列埠(RS232/USB-UART)通訊,常用於嵌入式開發、產線除錯

並提供**多組可儲存、可重複使用的巨集(Macro)**輸入功能,滿足重複性除錯指令或產線測試腳本的需求。

### 1.2 核心約束(不可妥協項目)
- **綠色軟體 / 免安裝**:單一 exe(或 exe + 隨附 config 資料夾),雙擊即可執行
- **不寫入 Windows 登錄檔(Registry)**
- **所有設定、Log、巨集資料存放於程式所在目錄的相對路徑**,方便整包搬移/USB 攜帶
- **目標機完全零依賴**:不要求使用者先裝任何 runtime/driver(驅動需求見 §5)
- 執行環境:Windows 10 1809+ / Windows 11(需要 ConPTY 支援)
- **開發機為 macOS**:所有編譯流程須可在 Mac 上透過 cross-compile 完成,不依賴 Windows 建置機

### 1.3 非目標(本版本不做)
- 不做 Linux/macOS 版本(首版僅 Windows,雖然底層 Rust/crate 大多跨平台,但 UI 打包目標只做 Windows)
- 不做雲端同步、帳號系統
- 不做 Telnet / Serial-over-network(可列入後續版本)

---

## 2. 技術選型(定案:Rust)

決策理由:在 macOS 開發機上,Rust 可直接 cross-compile 出 Windows exe,不需要 Windows 建置機/VM;C#+WPF 則因 WPF 屬 Windows Desktop workload,無法在 Mac 上建置,需額外準備 Windows 環境才能編譯。基於「完全在 Mac 上開發」的前提,選用 Rust。

| 項目 | 選用技術 | 說明 |
|---|---|---|
| 語言 | Rust (stable, 2021 edition) | 記憶體安全、無 GC、可靜態連結產出單一 exe |
| UI 框架 | `egui`(+ `eframe`) | 即時模式 GUI,純 Rust 實作,跨平台渲染一致,在 Mac 上可先跑 Mac 版做開發除錯,再 cross-compile 成 Windows exe |
| SSH | `russh`(或備選 `ssh2` / libssh2 binding) | 純 Rust async SSH 實作,避免額外原生依賴 |
| Console (偽終端) | `windows` crate 呼叫 Win32 **ConPTY API**(`CreatePseudoConsole`/`ResizePseudoConsole`/`ClosePseudoConsole`) | Windows 內建 API,只需 binding,無額外 DLL |
| UART | `serialport` crate | 封裝 Win32 Serial API,支援 Baud/Parity/StopBits/FlowControl |
| 終端模擬引擎 | 自研 Screen Buffer + 整合 `vte`(Alacritty 使用的 VT parser crate,MIT 授權)做 escape sequence 解析 | 不用整個搬 `vte` 的渲染層,只借用其 parser,渲染/畫面模型自己依 Horn 需求客製(含 HEX 顯示模式等非標準終端需求) |
| 設定/巨集儲存 | JSON,使用 `serde` + `serde_json`,存於 `./config/` | 人類可讀、好除錯、方便手動備份與匯出 |
| 非同步 Runtime | `tokio` | SSH/Serial/ConPTY I/O 皆為非同步,統一用 tokio 排程 |

### 2.1 Cross-compile 建置方式(Mac → Windows exe)

```bash
# 一次性安裝
brew install mingw-w64
rustup target add x86_64-pc-windows-gnu

# 編譯,靜態連結 CRT,確保產出 exe 零外部 DLL 依賴
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu
```

- 若未來相容性遇到 gnu target 的邊界狀況(少數 Win32 API/第三方 crate 僅支援 msvc ABI),備選改用 `cargo-xwin` + `x86_64-pc-windows-msvc` target,同樣可在 Mac 上完成、不需要 Windows 建置機
- CI(若啟用)可額外加 GitHub Actions `windows-latest` runner 做二次驗證編譯與實機煙霧測試,但非必要路徑

---

## 3. 系統架構

```
┌─────────────────────────────────────────────┐
│                UI Layer (egui/eframe)        │
│  - MainWindow (Tab 管理: 多個連線分頁)        │
│  - MacroPanel (巨集按鈕群組/編輯器)           │
│  - SessionManager (連線清單/新增/編輯)        │
│  - SettingsPanel                             │
└───────────────┬───────────────────────────────┘
                │ 事件 / 共享狀態 (Arc<Mutex<..>> 或 channel)
┌───────────────▼───────────────────────────────┐
│           Terminal Engine (共用核心)          │
│  - AnsiParser (基於 vte::Parser)              │
│  - ScreenBuffer (畫面格子矩陣 + 捲動緩衝)      │
│  - Renderer (egui 繪製:文字格、顏色、游標)     │
│  - InputHandler (鍵盤/巨集輸入 → bytes)       │
└───────┬───────────┬───────────┬───────────────┘
        │           │           │
┌───────▼─────┐┌────▼──────┐┌──▼────────────┐
│          Transport trait (Connect/Send/Recv/Close)        │
└───────┬─────┘└────┬──────┘└──┬────────────┘
        │            │           │
┌───────▼─────┐┌─────▼──────┐┌───▼────────────┐
│ SshTransport ││ConsoleTransport││ SerialTransport │
│ (russh)      ││ (ConPTY/windows-rs)││ (serialport)    │
└──────────────┘└────────────────┘└─────────────────┘
```

### 3.1 關鍵抽象:`Transport` trait
三種連線統一實作同一 trait,終端引擎與 UI 不需關心底層是 SSH/Console/UART:

```rust
#[async_trait]
pub trait Transport: Send {
    async fn connect(&mut self, profile: &SessionProfile) -> Result<()>;
    async fn send(&mut self, data: &[u8]) -> Result<()>;
    // 以 channel 方式對外推送收到的資料,而非同步回呼
    fn take_receiver(&mut self) -> mpsc::Receiver<TransportEvent>;
    fn disconnect(&mut self);
}

pub enum TransportEvent {
    Data(Vec<u8>),
    StatusChanged(ConnectionStatus),
    Error(String),
}
```

### 3.2 資料流
```
使用者輸入 / 巨集觸發
   → InputHandler 轉成 Vec<u8>
   → Transport::send()
   → (SSH Channel / ConPTY stdin / SerialPort::write)

遠端輸出
   → (SSH Channel / ConPTY stdout / SerialPort 讀取 loop)
   → mpsc channel 送出 TransportEvent::Data
   → AnsiParser (vte) 解析 escape sequence
   → ScreenBuffer 更新
   → egui 下一個 frame 重繪畫面
```

---

## 4. 功能模組詳細規格

### 4.1 SSH 終端
- 認證方式:密碼、私鑰(RSA/ED25519,支援 passphrase)、Keyboard-Interactive
- 支援 Port Forward(可列為 v1.1 功能,非首版必要)
- 連線逾時、斷線重連提示
- 終端類型回報:`xterm-256color`
- 視窗大小改變時透過 SSH channel 送出 window-change request 通知遠端

### 4.2 Console 終端
- 使用 Win32 `CreatePseudoConsole` 建立偽終端,子程序預設啟動 `cmd.exe` 或 `powershell.exe`(使用者可於設定選擇)
- 需正確處理 UTF-8 / GBK 編碼切換(cmd 預設 OEM 936/437,需可設定)
- 視窗 Resize 時呼叫 `ResizePseudoConsole`

### 4.3 UART 終端
- 連線參數:COM Port(自動列舉,用 `serialport::available_ports()`)、Baud Rate(含自訂輸入)、Data Bits、Parity、Stop Bits、Flow Control(None/RTS-CTS/XON-XOFF)
- 顯示模式切換:ASCII / HEX / 混合(HEX + ASCII side-by-side,類似 010 Editor 風格)
- 自動斷線偵測與重連(USB-UART 常見插拔情境)
- 送出資料選項:逐字元送出 / 整行送出,行尾可選 `\r` `\n` `\r\n` `無`

### 4.4 終端模擬引擎(共用核心,開發重點與風險項)
- 以 `vte::Perform` trait 實作 escape sequence 的回呼處理,對應到 ScreenBuffer 操作
- **相容度目標(已確認):完整 xterm-256color 相容**,涵蓋範圍包含但不限於:
  - 游標移動/定位全集(CUU/CUD/CUF/CUB/CUP/HVP 等)
  - 清除畫面/行(ED/EL 全模式)
  - 顏色:16色、256色 indexed、TrueColor(24-bit RGB,`\x1b[38;2;r;g;bm`)
  - 游標樣式(block/underline/bar,blink on/off)
  - 替代螢幕緩衝區(Alternate Screen Buffer,給 vim/htop/less 等全螢幕程式用)
  - 滑鼠回報模式(X10/VT200/SGR mouse reporting),供 vim mouse mode、tmux 等使用
  - Bracketed Paste Mode
  - Title bar 設定(OSC 0/1/2)
- 捲動緩衝區(Scrollback Buffer):預設 5000 行,可設定
- 支援基本滑鼠選取複製(純文字複製到剪貼簿,用 `arboard` crate)
- 編碼處理:UTF-8 為主,提供 GBK/Big5/Latin-1 切換(因應舊設備輸出,用 `encoding_rs` crate)
- **風險提示**:完整 xterm-256color 相容是大工程,預估會占整個專案可觀的工時比例(尤其 Alternate Screen、滑鼠回報、Bracketed Paste 這幾項容易漏邊界case),Phase 1~3 排程需預留足夠緩衝,並建議對照 `vttest` 工具逐項驗證

### 4.5 多組巨集(Macro)
**資料結構**
```json
{
  "id": "uuid",
  "name": "重啟服務",
  "type": "text | hex | sequence",
  "content": "systemctl restart myservice\n",
  "line_ending": "\\n",
  "hotkey": "Ctrl+F1",
  "group": "常用指令"
}
```

- 支援三種巨集型態:
  - `text`:純文字,送出前可選是否附加行尾符
  - `hex`:十六進位 bytes(UART 常用,如送出 `AA 55 01 02`)
  - `sequence`:多步驟,每步可設「送出內容」+「延遲(ms)」+「等待關鍵字後才進行下一步(timeout 可設)」— 適合產線測試腳本
- 支援變數替換:`${timestamp}`、`${date}`、`${counter}` 等,方便重複測試時區分批次
- UI:
  - 側邊巨集面板,依 `group` 分頁籤
  - 巨集可綁定快捷鍵(Ctrl/Alt/F-key 組合)
  - 巨集可直接拖曳排序、右鍵編輯/刪除/複製
- 儲存:`./config/macros.json`,跟隨 exe 攜帶,方便匯出給同事使用(提供匯入/匯出功能,支援合併或覆蓋)

### 4.6 連線 Session 管理
- Session Profile 儲存於 `./config/sessions.json`,包含:連線型態、主機/COM Port/參數、認證資訊
- **密碼儲存策略(已確認):Windows DPAPI 加密後存本機**
  - 用 `windows` crate 呼叫 `CryptProtectData`/`CryptUnprotectData`(DPAPI),以當前使用者帳號為金鑰加密密碼後,連同其他 session 設定存在 `./config/sessions.json`(密碼欄位為加密後的 base64 字串,非明文)
  - 特性取捨:DPAPI 綁定「使用者帳號 + 本機」,換電腦或換帳號後無法解密,需要重新輸入密碼(此為已知、可接受的「半綠色」限制,需寫入使用手冊告知使用者)
  - 私鑰的 passphrase 同樣走此機制;SSH 私鑰檔本身路徑可存,但檔案內容不複製進 config
- 支援多個 Tab 同時開啟不同連線(SSH + UART 同時監控很常見)
- 快速重連、最近使用清單

### 4.7 多語系(i18n)
- **UI 語言(已確認):中英雙語切換**
- 技術作法:用 `fluent` 或 `rust-i18n` crate 管理字串資源,語言檔存於 `./config/locales/{zh-TW,en}.ftl`(或編譯期內嵌 + 執行期可覆寫,方便日後社群翻譯)
- 預設語言:依系統語言自動偵測(Windows `GetUserDefaultLocaleName`),可在 Settings 手動覆寫並記住選擇
- 範圍:涵蓋選單、按鈕、對話框、錯誤訊息;Log 內容與使用者輸入資料不翻譯

### 4.8 其他
- Log 功能:可將單一 session 的所有收送資料存成 `.log`(純文字或含時間戳),存於 `./logs/`
- 主題:至少提供深色/淺色兩種配色
- 字型:可調整終端字型與大小(建議內嵌等寬字型,如打包 Cascadia Mono/Sarasa Mono 的 ttf 一併放入 exe,避免依賴系統字型缺字問題)
- 巨集檔案(已確認):`./config/macros.json` 明文存放,不做加密/防外流保護,匯出/匯入皆為明文 JSON

---

## 5. 綠色軟體 / 打包要求

| 要求 | 作法 |
|---|---|
| 免安裝 | `cargo build --release --target x86_64-pc-windows-gnu`,產出單一 `horn.exe` |
| 零外部依賴 | 編譯時加 `RUSTFLAGS="-C target-feature=+crt-static"`,CRT 靜態連結進 exe,不依賴 MinGW/VC++ runtime DLL |
| 不寫 Registry | 全程不使用 Windows Registry API;所有設定走 JSON 檔 |
| 設定可攜 | `./config/*.json`、`./logs/*.log` 皆為 exe 同目錄相對路徑,啟動時以 `std::env::current_exe()` 推算的目錄為基準,而非 `%APPDATA%` |
| 多檔案最小化 | 目標單一 exe + `config/` + `logs/` 兩個資料夾(首次執行自動建立) |
| 硬體驅動(非套件,但需提醒使用者) | USB-UART 轉接晶片(CH340/CP2102/FTDI 等)若 Windows 無內建驅動,仍需使用者自行安裝晶片廠商驅動;此為硬體層限制,寫入使用手冊 |
| 簽章(已確認:首版不做) | 不購買 Authenticode 憑證,於 Release Note 明確說明「未簽章,Windows SmartScreen 可能提示『未知發行者』,請點選『其他資訊』→『仍要執行』」 |

---

## 6. 開發階段規劃

| 階段 | 內容 | 產出 |
|---|---|---|
| Phase 0 | 專案骨架(cargo workspace)、cross-compile 流程驗證、`Transport` trait、egui 空視窗 | Mac 上編出的 horn.exe 可在 Windows 上雙擊開啟空視窗 |
| Phase 1 | UART Transport 串接,驗證 vte parser + ScreenBuffer | 可連接真實 UART 裝置並正確顯示 |
| Phase 2 | Console Transport (ConPTY) 串接 | 可嵌入 cmd/PowerShell 並支援互動程式(vim/top) |
| Phase 3 | SSH Transport (russh) 串接 | 可連線遠端 Linux 並正常互動 |
| Phase 4 | Macro 系統 + Session 管理 UI | 多組巨集可設定/觸發/儲存;Session 可存取 |
| Phase 5 | 綠色打包、靜態連結驗證、測試、文件 | 單一 exe,可在無網路/無安裝環境的乾淨 VM 上執行驗證 |
| Phase 6 (optional) | Log、主題、多編碼、Port Forward 等進階功能 | - |

---

## 7. 測試項目清單

- [ ] 乾淨 Windows VM(全新安裝,未裝任何 runtime)上雙擊可執行
- [ ] 用 `dumpbin /dependents` 或 Dependency Walker 確認 exe 不依賴任何非系統內建 DLL(驗證 `+crt-static` 生效)
- [ ] 刪除整個 Horn 資料夾後重新解壓,設定/巨集皆遺失(驗證「無殘留」特性,即綠色軟體真的不寫系統)
- [ ] SSH 連線密碼/金鑰登入、斷線重連
- [ ] Console 嵌入執行 vim、top、ping -t 等互動/串流輸出程式畫面正確
- [ ] UART 連接真實 USB-UART 裝置(或 `com0com` 虛擬埠對接)收送正確,HEX 模式顯示正確
- [ ] 巨集:text/hex/sequence 三種型態皆可正確觸發與送出
- [ ] 同時開啟 3 個不同型態連線 Tab 互不干擾
- [ ] 中文/非 UTF-8 編碼輸出正確顯示(測 GBK/Big5 來源)
- [ ] 用 `vttest` 逐項驗證 xterm-256color 相容度(游標定位、256色/TrueColor、Alternate Screen、滑鼠回報、Bracketed Paste)
- [ ] 高 DPI 情境測試:Windows 顯示設定 125%/150% 縮放下,UI 排版、字型清晰度、點擊座標是否正確(4K 筆電為主要情境)
- [ ] DPAPI 加密密碼:同帳號同機可正常解密自動帶入;換帳號/換機器驗證應提示重新輸入,而非 crash 或顯示錯誤密碼
- [ ] 中英語言切換即時生效,且偏好設定可保存

---

## 8. 待確認事項 — 已全數確認(v0.3)

| # | 問題 | 決定 |
|---|---|---|
| 1 | 密碼儲存策略 | **Windows DPAPI 加密後存本機**(換機器/帳號需重新輸入) |
| 2 | 終端模擬相容度目標 | **完整 xterm-256color 相容**(非僅常見工具子集,Phase 1~3 工時需預留緩衝) |
| 3 | 是否需要簽章憑證 | **不需要**,首版不做,Release Note 註明未簽章 |
| 4 | 巨集檔案是否需要保護 | **不需要**,明文 JSON 即可 |
| 5 | UI 語言 | **中英雙語切換**(預設依系統語言偵測) |
| 6 | 高 DPI 縮放測試 | **需要**,已加入第 7 章測試清單 |
| 7 | COM Port 驅動下載連結 | **不做**,留給後續版本 |

> 本章節已無待決議事項,規格可直接進入 Phase 0 開發。若開發過程中發現新的技術或範疇問題,於此文件新增小節追加決策記錄。

---

## 9. 目錄結構(程式碼專案,非執行時目錄)

```
Horn/
├── docs/
│   └── TRD.md                 ← 本文件
├── Cargo.toml                  (workspace root)
├── crates/
│   ├── horn-app/               (egui 主程式, UI)
│   ├── horn-terminal/          (AnsiParser(vte), ScreenBuffer, Renderer)
│   ├── horn-transport/         (Transport trait + Ssh/Console/Serial 實作)
│   └── horn-macro/             (巨集引擎)
└── tests/                      (整合測試)
```

執行時(發佈後)目錄:
```
horn.exe
config/
  sessions.json
  macros.json
  settings.json
logs/
  (執行後動態產生)
```

---

*本文件 v0.3:技術選型(Rust, cross-compile from macOS)與第 8 章全部 7 項決策均已確認,規格凍結,可進入 Phase 0 開發。*
