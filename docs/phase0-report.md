# Phase 0 Report — Horn Terminal Project Skeleton & Cross-Compile Verification

**日期:** 2026-12-08  
**狀態:** ✅ 完成  
**目標:** 建立 Rust cargo workspace 骨架、驗證 macOS → Windows x86_64 cross-compile 流程

---

## 1. Workspace 結構

```
Horn/
├── Cargo.toml                     (workspace root, 2 crates)
├── Cargo.lock
├── docs/
│   └── TRD.md                    (v0.3, 已定案技術規格書)
└── crates/
    ├── horn-core/                 (放空的 core crate, 未來存放 Transport trait + VT100 parser)
    │   ├── Cargo.toml
    │   └── src/
    │       └── lib.rs
    └── horn-app/                  (egui/eframe GUI 主程式)
        ├── Cargo.toml
        └── src/
            └── main.rs            ("Hello from Horn" 最小 egui 窗口)
```

### Cargo.toml (workspace root)

```toml
[workspace]
members = [
    "crates/horn-core",
    "crates/horn-app",
]
resolver = "2"

[workspace.package]
version = "0.1.0"
edition = "2021"
authors = ["Horn Contributors"]
license = "MIT"
```

### horn-core/Cargo.toml (空殼)

```toml
[package]
name = "horn-core"
version.workspace = true
edition.workspace = true
authors.workspace = true
license.workspace = true

[dependencies]
```

**horn-core/src/lib.rs:** 僅保留 `pub mod prelude {}`，為未來 ISessionTransport trait、VT100/xterm-256color parser、Screen Buffer 預留空間。

### horn-app/Cargo.toml (eframe GUI)

```toml
[package]
name = "horn-app"
version.workspace = true
edition.workspace = true
authors.workspace = true
license.workspace = true

[[bin]]
name = "horn"
path = "src/main.rs"

[dependencies]
horn-core = { path = "../horn-core" }
eframe = "0.33"
```

**horn-app/src/main.rs:** 使用 `eframe::run_native` 建立視窗，標題為 "Horn Terminal"，中央顯示 "Hello from Horn"。無其他功能。

---

## 2. Cross-Compile 建置流程

### 2.1 環境安裝

| 步驟 | 指令 | 結果 |
|------|------|------|
| 安裝 Rust (rustup) | `curl -sSf https://sh.rustup.rs \| sh -s -- -y` | ✅ rustc 1.100.1, cargo 1.100.1 |
| 新增 Windows target | `rustup target add x86_64-pc-windows-gnu` | ✅ 安裝成功 |
| 安裝 MinGW | `brew install mingw-w64` | ✅ mingw-w64 14.0.0_3 (含 gcc-16.2.0) |

### 2.2 編譯指令

依照 TRD §9 的指示，使用靜態 CRT 連結：

```bash
export PATH="/opt/homebrew/Cellar/mingw-w64/14.0.0_3/bin:$PATH"
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu
```

---

## 3. 編譯結果

### ✅ 成功產出 .exe

| 項目 | 數值 |
|------|------|
| **路徑** | `target/x86_64-pc-windows-gnu/release/horn.exe` |
| **檔案大小** | 14,448,280 bytes (13.78 MB) |
| **檔案類型** | `PE32+ executable (console) x86-64 (stripped to external PDB), for MS Windows` |
| **編譯狀態** | `Finished release profile [optimized]` — 無錯誤，僅 1 個 warning |

### 編譯 Warning（非錯誤）

```
warning: unused dependency `horn-core`
  --> crates/horn-app/Cargo.toml:13:1
   |
13 | horn-core = { path = "../horn-core" }
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
```

**分析:** 這是 Phase 0 預期行為。horn-core crate 尚未在程式碼中 `use`，但已在 Cargo.toml 宣告相依關係（Phase 1+ 將開始使用）。不影響編譯成功與 .exe 可用性。若欲消除此 warning，可在 `main.rs` 開頭加 `#[allow(unused_extern_crates)] extern crate horn_core;`，或等 Phase 1 實作時自然消失。

### 備案評估：MSVC target + cargo-xwin

| 項目 | GNU (已使用) | MSVC + cargo-xwin (備案) |
|------|-------------|------------------------|
| **可行性** | ✅ 成功編譯 | 未測試（無需啟用） |
| **安裝複雜度** | 只需 `brew install mingw-w64` + `rustup target add` | 需 `cargo install cargo-xwin`，xwin crate 下載 Windows SDK |
| **建議** | **預設採用 GNU** (TRD §2.1 指定) | 僅在少數 Win32 API crate 不支援 gnu ABI 時切備案 |

---

## 4. 遇到的問題與解決方法

### 問題 0：Rust toolchain 未安裝
- **症狀:** `rustc` 不在 PATH，cargo 找不到
- **原因:** 本機首次設定，尚未安裝 rustup
- **解決:** 執行 `curl -sSf https://sh.rustup.rs | sh -s -- -y` 安裝 stable toolchain
- **版本:** rustc 1.100.1 (2026-11-25 release)

### 問題 1：mingw-w64 未預裝
- **症狀:** `x86_64-w64-mingw32-gcc` 不存在
- **解決:** `brew install mingw-w64`，成功安裝 14.0.0_3（~356 MB）

### 備查：若遇到 sudo 權限問題
- brew 安裝可能需 sudo（視環境而定），本次執行無此問題
- 若失敗則備案為：嘗試 `x86_64-pc-windows-msvc` target + `cargo-xwin`，但 xwin crate 需在 Mac ARM64 上下載 Windows SDK for ARM emulation，速度較慢

---

## 5. 檔案清單 (不含 target/)

| 路徑 | 大小 | 說明 |
|------|------|------|
| `Cargo.toml` | 192 B | workspace root, 定義兩個 crate member |
| `Cargo.lock` | auto-generated | 392 packages locked at highest compatible versions |
| `crates/horn-core/Cargo.toml` | 145 B | 空殼，無 dependencies |
| `crates/horn-core/src/lib.rs` | ~178 B | 僅 `pub mod prelude {}` |
| `crates/horn-app/Cargo.toml` | 242 B | eframe + horn-core 相依 |
| `crates/horn-app/src/main.rs` | ~1 KB | egui 最小窗口，標題 "Horn Terminal" + "Hello from Horn" |

---

## 6. 下一步 (Phase 1)

根據 TRD §6 Phase 規劃：
1. **horn-core:** 實作 `ISessionTransport` trait 抽象接口
2. **horn-app:** 將 Transport 抽象接入 egui 窗口
3. **VT100 parser:** 整合 `vte` crate 做 escape sequence 解析

---

*Report generated: 2026-12-08*  
*Verified by: cargo build output + file command on the produced .exe*
