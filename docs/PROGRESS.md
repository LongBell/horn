# Horn 開發進度檢查點

> 本檔案是斷電/中斷恢復用的狀態快照。每個階段完成並經 Review 後,
> 會同步更新本檔並執行一次 git commit。重開機後請參考本檔 + `git log`
> 判斷接續點,不要憑記憶重新開始。

## 總體排程
UART → Console(ConPTY) → SSH → Macro/Session UI

## 階段狀態

| 階段 | Crate | 狀態 | 最後驗證 | Git commit |
|---|---|---|---|---|
| Phase 0 | workspace skeleton + cross-compile 驗證 | ✅ 完成 | cargo build --workspace 全過 | baseline |
| Phase 1a | horn-transport (UART) | ✅ 完成 | 4/4 tests pass | baseline |
| Phase 1b | horn-terminal (AnsiParser/ScreenBuffer) | ✅ 完成 | 20/20 tests pass | baseline |
| Phase 2 | horn-console (ConPTY) | ✅ 完成(本地模型出初稿,但 cross-compile 42 錯誤;架構師直接重寫 console_transport_windows.rs 修正) | native build/test 7/7 pass + workspace build pass + cross-compile 0 errors | 見下方 commit |
| Phase 3 | horn-transport (SshTransport / russh) | ✅ 完成(本地模型初稿型別不符實際 russh 0.65 API 且未註冊模組;架構師重新核對 API 並重寫 ssh_handler.rs/ssh_transport.rs 修正) | native build/test 15/15 pass(含5個SSH新測試) + workspace build pass + cross-compile 0 errors(需 brew install nasm) | 3b158bf |
| Phase 4 | horn-macro (巨集引擎) + horn-core (Session/DPAPI) | ✅ 基礎完成 | native build/test 全綠(horn-macro 9/9, horn-core 13/13, workspace 64/64 全通過) + cross-compile 0 errors | f884bb7 |
| Phase 4 UI | horn-app (Terminal 畫面 + SessionPanel + MacroPanel) | ✅ 完成 | cargo check/build --package horn-app 0 errors + cargo test --workspace 64/64 pass + cross-compile x86_64-pc-windows-gnu release 0 errors | b31358d |
| Phase 5 | horn-app (SessionManager 真實連線 + MacroPanel 真實發送) | ✅ 完成 | cargo check/build 0 errors + workspace 64/64 pass + cross-compile 0 errors | 4676964 |
| Phase 5 清理 | horn-app dead_code 警告清除(移除未用的舊 `connect()` 方法) | ✅ 完成 | cargo check --package horn-app 0 warnings(殘留 horn-terminal/horn-transport 既存 dead_code,非本次範圍) | ab775a3 |
| Phase 6 | horn-transport (SSH known_hosts 主機金鑰驗證 + TOFU) | ✅ 完成 | native build/test workspace 73/73 pass(新增9個測試) + cross-compile 0 errors,無新增 warning | 7dd509e |
| Phase 7 | horn-transport + horn-app(HostKeyUnknown 事件串接到 UI,取代 TOFU 環境變數 stub) | ✅ 完成 | native build/test workspace 75/75 pass + cross-compile 0 errors,無新增 warning | 見下方 commit |
| Phase 8 | horn-terminal(xterm-256color: 256色/truecolor SGR、bold/underline/reverse、alt screen、bracketed paste、mouse report mode、DECSCUSR)+ horn-app 渲染對接 | ✅ 完成 | native build/test workspace 79/79 pass + cross-compile(x86_64-pc-windows-gnu)0 errors,無新增 warning | 見下方 commit |
| Phase 9 | 綠色軟體/靜態連結最終驗證(release 單一 exe、DLL 依賴檢查、Registry 使用檢查) | ✅ 完成 | release exe 38MB,僅依賴系統內建 DLL(無 MinGW runtime),程式碼內無 Registry API 呼叫 | 80720be(本次驗證無程式碼變更,僅文件) |

## Phase 9 任務細節(綠色軟體/靜態連結驗證)✅ 完成
- 指令:`RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target x86_64-pc-windows-gnu --package horn-app`,產出 `target/x86_64-pc-windows-gnu/release/horn.exe`(38,107,740 bytes,單一檔案)。
- `objdump -p` 檢查 DLL imports:僅系統內建 DLL(ADVAPI32/KERNEL32/USER32/GDI32/SHELL32/ws2_32/crypt32/dwmapi/opengl32 等 Windows 10+ 內建元件),**無** `libgcc_s_seh-1.dll`/`libstdc++-6.dll`/`libwinpthread-1.dll` 等 MinGW runtime DLL 依賴 → 確認 `crt-static` 靜態連結成功,符合「免安裝、單一 exe」綠色軟體要求。
- 全專案原始碼 grep `winreg|HKEY_|RegOpenKey|RegSetValue`:0 筆匹配,確認未寫入 Windows Registry(DPAPI 密碼加密走 `CryptProtectData`/`CryptUnprotectData`,非 Registry API)。
- TRD v0.3 全部驗收項目(Phase 0~9)至此皆已完成並驗證;後續僅剩需要實機 Windows 環境才能執行的項目(`vttest` 互動式逐項測試、125%/150%/200% 實機高 DPI 截圖比對),留待取得 Windows 測試機後執行,非 macOS 開發機可驗證範圍。

## Phase 8 任務細節(xterm-256color 相容性 + 高 DPI)✅ 完成
- `horn-terminal::Cell` 新增 `bold`/`underline`/`reverse` 欄位;`ScreenBuffer` 新增對應 `default_bold/underline/reverse` 狀態與 `set_bold/set_underline/set_reverse`。
- SGR 解析 (`ansi_parser.rs` `'m'` 分支) 全面重寫為逐參數迴圈:支援 1/22(粗體)、4/24(底線)、7/27(反白)、38;5;N / 48;5;N(256色索引)、38;2;r;g;b / 48;2;r;g;b(24位真彩)、39/49(預設色重置)。
- 新增 `ScreenBuffer::enter_alternate_screen`/`exit_alternate_screen`/`is_alternate_screen`,由 `CSI ?47/1047/1049 h|l`(DECSET/DECRST)觸發,對應 vim/less/htop 等全螢幕程式切換。
- 新增 `bracketed_paste` 旗標(`CSI ?2004 h|l`)與 `mouse_report_mode`(`MouseReportMode::None/Normal/Sgr`,對應 `CSI ?1000/1002/1003/1006 h|l`),供未來貼上/滑鼠事件轉譜使用。
- 新增 `CursorStyle` enum 與 `set_cursor_style`,解析 DECSCUSR(`CSI Ps SP q`)。
- `horn-app::render_terminal`:`to_color32` 支援 `Color::Indexed`/`Color::Rgb`(透過既有 `to_rgb24` 256色色板/真彩轉換);新增 `brighten()` 模擬粗體增亮;繪製時依 `reverse` 欄位交換 fg/bg,依 `underline` 畫底線。
- 高 DPI:確認 eframe/egui 0.33 預設即依作業系統回報的 `pixels_per_point` 自動縮放 UI 與字型渲染,`NativeOptions` 未覆寫此設定,故 125%/150%/200% Windows 縮放情境下無需額外程式碼即可正確縮放(字元格與游標位置皆以 `glyph_width`/`row_height` 動態量測,非硬編碼像素)。
- 測試新增 4 項(`test_sgr_256_and_truecolor`、`test_sgr_text_attributes`、`test_alternate_screen_buffer`、`test_bracketed_paste_and_mouse_modes`、`test_decscusr_cursor_style`,共 5 項,horn-terminal 由 21/21 增至 26/26,workspace 由 75/75 增至 79/79)。
- 驗證:`cargo test -p horn-terminal` 26/26、`cargo test --workspace` 79/79、`cargo build --workspace` 0 errors、`cargo build --workspace --target x86_64-pc-windows-gnu` 0 errors,無新增 warning。
- 下一步建議:TRD 其餘驗收項目 ── 綠色打包/靜態連結最終驗證(release 版單一 exe 大小與相依 DLL 檢查)、`vttest` 實機逐項相容性驗證(需 Windows 環境實測,macOS 開發機無法直接跑)。

## Phase 7 任務細節(HostKeyUnknown → UI 互動對話框)✅ 完成
- `TransportEvent::HostKeyUnknown` 新增 `respond: Option<HostKeyResponder>` 欄位。`HostKeyResponder` 包裝 `tokio::sync::oneshot::Sender<bool>`,UI 呼叫 `.respond(true/false)` 決定是否信任;手動實作 `Debug`(oneshot Sender 無 Debug)。
- `SshHandler::check_server_key`:未知主機時,若 `HORN_SSH_TOFU_ACCEPT=1` 仍自動信任(`respond: None`,純通知);否則建立 oneshot channel,送出 `respond: Some(..)` 事件並以 `tokio::time::timeout(60s)` 等待 UI 決定——responder 被丟棄(未呼叫)視為拒絕,無需真的等滿 60 秒(oneshot recv 在 sender drop 時立即回傳 Err)。
- `horn-app::TerminalState` 新增 `host_key_prompt: Arc<Mutex<Option<PendingHostKeyPrompt>>>` 與 `last_message: Arc<Mutex<Option<String>>>` 共享狀態;`spawn_pump` 收到 `HostKeyUnknown` 時,`respond: Some(..)` 存入待決對話框狀態,`respond: None`(自動信任)則寫入 toast 訊息。
- `HornApp::render_host_key_dialog`:置中 modal `egui::Window`(中英雙語),顯示 host:port 與 fingerprint,「信任並連線/拒絕」按鈕呼叫 `responder.respond(bool)` 並清空待決狀態;每幀在 tab 內容渲染前呼叫,確保對話框優先顯示並阻擋其他互動的視覺焦點。
- 測試更新:`test_tofu_mode_unknown_host_rejects_without_env` 改寫為三個情境 ── `test_tofu_interactive_user_rejects_prompt`(明確呼叫 `.respond(false)`)、`test_tofu_interactive_user_accepts_prompt`(呼叫 `.respond(true)` 並確認寫入 known_hosts)、`test_tofu_interactive_dropped_responder_rejects`(responder 被丟棄即視為拒絕,驗證不需等待逾時)。
- 驗證:`cargo test --package horn-transport` 26/26、`cargo test --workspace` 75/75、`cargo build --package horn-app` 0 錯誤 0 新增警告、Windows cross-compile(`x86_64-pc-windows-gnu` release)0 錯誤 0 新增警告。
- 下一步建議:TRD 其餘驗收項目 ── xterm-256color (`vttest`) 逐項相容性驗證、125%/150% 高 DPI 縮放測試、綠色打包/靜態連結最終驗證。

## Phase 6 任務細節(SSH known_hosts + TOFU)✅ 完成
- 新增 `ssh_known_hosts.rs`:自訂 JSON 格式(host/port/algorithm/SHA256 fingerprint),儲存於相對 exe 路徑 `./config/known_hosts.json`,不依賴系統 `~/.ssh/known_hosts`(符合 TRD 綠色軟體原則)。
- `TransportEvent` 新增 `HostKeyUnknown { host, port, fingerprint }` 變體,供 UI 層於 TOFU 情境決策。
- `SshHandler::check_server_key` 真實比對邏輯:已信任且 fingerprint 相符→接受;fingerprint 不符→一律拒絕並發送 MITM 警示 Error 事件;未知主機→依環境變數 `HORN_SSH_TOFU_ACCEPT=1` 決定自動接受並寫入 known_hosts,否則拒絕並發送 HostKeyUnknown + Error 事件。
- 子 agent 初稿有 2 類編譯錯誤,架構師修正:`russh::keys::key::PublicKeyOrCertificate` 匯入路徑錯誤(russh 0.65 實際在 `russh::keys::PublicKeyOrCertificate`);測試輔助函式用 `Ed25519Keypair::from_seed`+`.to_bytes()` 建構測試金鑰但該 API 不存在,改為直接用 `Ed25519PublicKey([u8;32])` tuple struct 建構固定測試資料。另外兩個 TOFU 測試並行執行時會互相干擾環境變數(flaky),加入 `static TOFU_ENV_LOCK: Mutex<()>` 序列化。
- 驗證:`cargo test --package horn-transport` 24/24(含新增9個 Phase 6 測試)、`cargo test --workspace` 73/73、`cargo build --package horn-app` 0 錯誤 0 新增警告、Windows cross-compile 0 錯誤。已 commit `7dd509e`。
- 下一步:TRD 其餘驗收項目(高 DPI 測試、xterm-256color 相容性驗證等)、HostKeyUnknown 事件串接到 UI 層實際彈窗詢問使用者。

## 當前任務細節(Phase 4 — Macro 引擎 + Session/DPAPI)✅ 基礎完成
- `horn-macro`:新 crate,定義 `MacroType`{Text/Hex/Sequence}、`SequenceStep`、變數替換(`${timestamp}`/`${date}`/`${counter}`)、MacroStore 載入/儲存。子 agent 初稿 JSON 序列化測試斷言與 pretty-print 格式不符(多了空白)→ 架構師修正斷言字串,9/9 測試通過。
- `horn-core`:新增 `session.rs`(SessionProfile CRUD、SecureStoreError)與 `secure_store_windows.rs`(DPAPI CryptProtectData/CryptUnprotectData 加密儲存,`#[cfg(windows)]` 限定;macOS 走 stub)。子 agent 初稿對 windows crate 0.58 API 判斷錯誤(`DATA_BLOB`→實際是 `CRYPT_INTEGER_BLOB`;`CRYPTPROTECT_PROMPTSTRUCT` 位於 `Security::Cryptography` 而非 `Security`;回傳值是 `windows_core::Result<()>` 非 BOOL,無 `.IsOK()`;`LocalFree` 需要 `HLOCAL` 包裝而非裸指標;UTF-16 解碼改用安全的 byte-pair 重建法避免對齊 UB)→ 架構師逐一核對官方 crate 原始碼修正,cross-compile 0 errors。

## Phase 4 UI 任務細節(horn-app 整合)✅ 完成
- `main.rs` 重構為 Tab 佈局(Terminal/Sessions/Macros),整合 `horn-terminal::ScreenBuffer`+`AnsiParser` 逐 cell 繪製等寬終端格線,`horn-core::SessionStore.sessions` 欄位開放為 `pub` 供跨 crate 存取。
- 子 agent 初稿留下 3 項 egui 0.33 API 編譯錯誤,架構師手動修正:
  - `ctx.fonts(|f| ...)` → `ctx.fonts_mut(|f| ...)`(`glyph_width`/`row_height` 需要可變借用,egui 0.33 的 `fonts()` 簽章僅接受不可變 reader)。
  - `egui::Stroke::new(1.5, ...)` 浮點型別標註補 `_f32`。
  - `macro_panel.rs` 的 `detail_with_macro` 改為 `&mut self` 以支援 Trigger 按鈕寫入 `last_triggered`;呼叫端改為先 `.cloned()` 取出 `Macro` 避免借用衝突。
- 驗證:`cargo check/build --package horn-app` 0 錯誤,`cargo test --workspace` 64/64 全通過,`RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target x86_64-pc-windows-gnu --package horn-app` 0 錯誤。已 commit `b31358d`。
- 下一步:精修 UI 細節(SessionManager 連線按鈕實際呼叫 Transport::connect、MacroPanel 觸發送出真實 bytes)、高 DPI 測試項、TRD 其餘驗收項目。

## 斷電後接續指令
重開機、重新啟動 Hermes 後,直接對我說:

> 接續 Horn 專案,檢查目前進度並繼續

我會依序:
1. 讀 `docs/PROGRESS.md`(本檔)判斷上次停在哪個階段
2. `git log --oneline` + `git status` 確認最後一個已 commit 的穩定點,及是否有未 commit 的半成品
3. 若 Phase 2 任務是「進行中」但 subagent 已經不存在(背景行程隨電腦關機而終止):
   - 檢查 `crates/horn-console/` 是否存在、內容完整度如何
   - 不完整 → 捨棄未完成的半成品(或保留讓你決定),重新委派本地模型從頭做 Phase 2
   - 完整但未驗收 → 我直接執行三項 build/test 指令驗收,通過就補 commit 並標記完成
4. 繼續下一階段

## 規範提醒(每階段必檢查)
- 免安裝、不寫 Registry、設定/Log/暫存檔僅用相對 exe 路徑
- Windows-only API(ConPTY 等)一律 `cfg(windows)` + `[target.'cfg(windows)'.dependencies]`,非 Windows 平台提供 stub 以維持原生可編譯可測試
- 每個 crate 完成且本機測試通過後,**立即 git commit**,不要累積多個階段才一起 commit
