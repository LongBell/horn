# Phase 1 Report — `horn-terminal` crate

## 新增檔案
- `crates/horn-terminal/Cargo.toml`
- `crates/horn-terminal/src/lib.rs`（re-export: `Cell`, `Color`, `ScreenBuffer`, `AnsiParser`）
- `crates/horn-terminal/src/screen.rs`（`ScreenBuffer` 實作）
- `crates/horn-terminal/src/ansi_parser.rs`（`AnsiParser` + `vte::Perform` 實作）
- Workspace root `Cargo.toml`：`members` 加入 `"crates/horn-terminal"`（未更動 `horn-core`/`horn-app` 既有內容）

## vte 版本與 API 差異
規格原先假設 `vte = "0.13"`，實際採用 **`vte = "0.15"`**（0.13 已不是可編譯的最新 0.x 組合，0.15 為目前穩定版）。主要 API 差異與對應修正：

| 規格假設 (0.13) | 實際 (0.15) | 修正方式 |
|---|---|---|
| `Params<'a>` 帶 lifetime | `Params` 無 lifetime，owned iterator | 移除 `'a`，改用擁有權迭代 |
| CSI 參數迭代回傳 `&u16` 需 `**p` | 參數本身已是 `u16`，直接 `*p` | 修正解參考樣式 |
| `csi_dispatch` 參數收集 `.next()` 只抓第一組 | 需遍歷所有 CSI 參數群組（含分號分隔的多組） | 改為 `.map(\|row\| row.first().copied().unwrap_or(0) as u32).collect()` |
| `Parser::new()` 預設 buffer | 需指定 const generic | 改用 `Parser<1024>`（OSC raw buffer 容量） |
| `parser.advance(self, bytes)` 直接呼叫 | 造成 `self.parser` 與 `self` 的 double mutable borrow | 將 `parser: Option<Parser<1024>>` 欄位，`feed()` 內先用 `mem::replace`/`take` 把 parser 暫時移出 struct 再呼叫 `advance(self, bytes)`，呼叫完畢後放回 |

## `ScreenBuffer` 實際欄位設計
```rust
pub struct ScreenBuffer {
    grid: Vec<Vec<Cell>>,              // rows × cols 可見畫面格矩陣
    pub rows: usize,
    pub cols: usize,
    pub cursor: CursorState,           // .row/.col 皆為 0-based
    default_fg: Color,
    default_bg: Color,
    scrollback: VecDeque<Vec<Cell>>,   // 捲出畫面外的歷史行，FIFO
    max_scrollback: usize,             // 預設上限 5000 行
}

pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
}

pub enum Color {
    Default,
    Black, Red, Green, Yellow, Blue, Magenta, Cyan, White,
    BrightBlack, BrightRed, BrightGreen, BrightYellow,
    BrightBlue, BrightMagenta, BrightCyan, BrightWhite,
}
```
- **座標轉換規則**：內部一律 0-based；ANSI CUP/HVP (`CSI row;col H`) 與其他 1-based 定位指令在解析時統一 `-1` 後寫入 `cursor.row/col`，已於程式碼註解中說明。
- **16 色 SGR**：對應 30-37（前景）/40-47（背景）與 90-97/100-107（高亮前景/背景），`\x1b[0m` 重置為 `Color::Default`。TrueColor/256 色未實作（符合規格，留待後續）。

## `AnsiParser` 實作重點
- 內部欄位：`buffer: ScreenBuffer`, `parser: Option<vte::Parser<1024>>`。
- `pub fn feed(&mut self, bytes: &[u8])` 為唯一對外入口，內部透過 `mem::take`/`replace` 技巧避開 double-borrow 後呼叫 `parser.advance(self, bytes)`。
- 實作 `vte::Perform`：
  - `print()`：一般可印字元寫入游標位置，游標前進，超出行尾觸發自動換行（`write_char` 內 `new_line(true)`，確保跨行時 column 歸零）。
  - `execute()`：處理 `\n`（LF，僅換行/捲動，不歸零 col，除非呼叫端走 `new_line(true)` 路徑）與 `\r`（CR，col 歸 0）。
  - `csi_dispatch()`：CUU/CUD/CUF/CUB 游標相對移動；CUP/HVP 絕對定位（1-based → 0-based）；ED（`\x1b[2J` 全清、`\x1b[J` 清游標到畫面尾）；EL（`\x1b[K`/`\x1b[0K` 游標到行尾、`\x1b[1K` 行首到游標、`\x1b[2K` 整行）；SGR 顏色。

## 單元測試（20 項全過，涵蓋規格要求的 4-5 項情境）
關鍵案例：
- `test_plain_text_write` — 餵 `b"Hello"`，驗證游標位置與格子內容
- `test_lf_and_cr` — 餵 `b"Hello\r\nWorld"`，驗證換行後游標位置
- `test_erase_display` — 餵 `\x1b[2J` 後畫面全空白
- `test_cursor_positioning` — 餵 `\x1b[5;10H` 後游標為 (row=4, col=9)（0-based，對應 1-based 的 5;10）
- `test_auto_wrap` / `test_write_and_wrap` — 驗證超出行尾的自動換行與游標歸零
- `test_erase_in_line` — EL 模式 0/1/2 清除範圍驗證

### 修復過程中的除錯紀錄
1. 欄位可見度不足（`E0616`，測試存取私有欄位）→ 改為 `pub(crate)`。
2. 測試迭代器型別錯誤 → 改用 `.chars()`。
3. `write_char` 自動換行時 column 未歸零 → `new_line(false)` 改為 `new_line(true)`，並同步修正 `test_write_and_wrap` 斷言（col=5 寫入後應變為 row+1, col=1）。
4. `csi_dispatch` 參數收集 bug：原本 `.next()` 只抓第一組 CSI 參數，導致含多個分號分隔參數的指令（如 `\x1b[5;10H`）解析錯誤 → 改為遍歷所有參數群組。
5. `test_erase_display` 斷言值錯植（`'G'` 應為 `'D'`）→ 修正斷言。
6. `test_erase_in_line` 最終一項失敗：斷言邏輯本身有誤——測試先以 EL 模式 0（從游標到行尾）清除了 col 4-9，之後再用 EL 模式 1（行首到游標，col 0-6）清除，但斷言仍預期 col 8 维持 `'X'`，忽略了第一步已清除 col 8。經追蹤 `erase_to_end_of_line`/`erase_to_cursor_of_line` 實作邏輯皆正確符合 VT100 spec 後，判定是測試斷言誤寫，修正為 `col 8 應為 ' '`（因已被前一步驟清除）。

## Build / Test 最終結果
```
$ cargo build --package horn-terminal
   Finished `dev` profile [unoptimized + debuginfo] — exit 0（僅 1 項 dead_code warning：`cell()` helper 未被使用）

$ cargo test --package horn-terminal
running 20 tests
... (全部 ok，含 ansi_parser:: 8 項、screen:: 12 項)
test result: ok. 20 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

全專案 `cargo build --workspace` 與 `cargo test --workspace`（含 `horn-core`, `horn-app`, `horn-transport`, `horn-terminal`）已複驗通過，exit code 0，無編譯錯誤。

## 待辦（留給下一階段）
- `cell()` helper 目前未被外部呼叫，Phase 2 整合 `horn-app` UI 渲染迴圈時可消除 dead_code warning。
- TrueColor/256 色、scrollback 的實際捲動顯示（目前僅資料結構已備妥，UI 尚未串接）留待 Console/SSH 階段。
