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
| Phase 2 | horn-console (ConPTY) | 🔄 進行中(委派本地模型執行中,delegation_id=deleg_7f27d4dc, subagent sa-0-92b46a7f) | 尚未驗收 | 尚未 commit |
| Phase 3 | SSH transport | ⬜ 未開始 | - | - |
| Phase 4 | Macro / Session UI | ⬜ 未開始 | - | - |

## 當前任務細節(Phase 2 — horn-console)
- 目標:新增 `crates/horn-console`,實作 `ConsoleTransport`(`cfg(windows)` 真實 ConPTY + `cfg(not(windows))` stub 雙軌設計)
- 驗收標準:
  1. `cargo build --package horn-console`(native macOS)
  2. `cargo test --package horn-console`(native macOS,3-4 個不依賴真實 Windows 的單元測試)
  3. `cargo build --package horn-console --target x86_64-pc-windows-gnu`(交叉編譯,**最重要驗收項**)
  4. 報告寫入 `docs/phase1-console-report.md`
- 若斷電時此任務仍在背景執行:本機 Ollama subagent 進程會被直接砍斷,**不會自動恢復**,已寫入磁碟但未 commit 的檔案可能不完整。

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
