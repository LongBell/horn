# Phase 1 — horn-console (ConPTY) Report

## Status: ✅ Complete — all acceptance gates pass

| Check | Result |
|---|---|
| `cargo build --package horn-console` (native macOS) | ✅ 0 errors |
| `cargo test --package horn-console` (native macOS) | ✅ 7/7 passed |
| `cargo build --workspace` (native macOS, all crates) | ✅ 0 errors |
| `cargo build --package horn-console --target x86_64-pc-windows-gnu` | ✅ 0 errors |

## Summary

`horn-console` implements the third Transport-layer backend (after UART in
`horn-transport`): a Windows ConPTY-backed pseudo-console. It reuses
`horn_transport::{Transport, TransportEvent, TransportError, ConnectionStatus}`
rather than redefining them.

Dual-platform design:
- `cfg(windows)` → `console_transport_windows.rs`: real ConPTY implementation.
- `cfg(not(windows))` → `console_transport_stub.rs`: `connect()` returns
  `TransportError::Io("ConPTY only supported on Windows")`; same public API so
  call sites never need `cfg(...)`.
- `windows` crate (v0.58) dependency is confined to
  `[target.'cfg(windows)'.dependencies]` so macOS native builds never try to
  pull in Win32 bindings.

## History: local-model draft → architect rewrite

A local-model subagent (`qwen3.6:35b-a3b-mxfp8`, task `deleg_7f27d4dc`) produced
the crate skeleton, `ConsoleConfig`/`ConsoleShell`, the stub, the 7 unit tests,
and got native build/test green (7/7). Its `console_transport_windows.rs` draft,
however, failed cross-compilation with **42 errors** and the subagent hit its
iteration cap before fixing them. The architect (this session) took over the
Windows-specific file directly rather than re-delegating, because the issues
were deep windows-rs 0.58 API/ownership details.

### Root causes found in the draft, and fixes applied

1. **Wrong ConPTY I/O model.** The draft tried to drive the pseudo console with
   `ReadConsoleOutputW`/`WriteConsoleInputW` (real-console screen-buffer APIs).
   ConPTY is not a screen buffer — it's a byte stream. Fixed by switching to the
   actual contract: `CreatePipe` x2 (stdin pipe, stdout pipe) → pass one end of
   each to `CreatePseudoConsole` → do plain `ReadFile`/`WriteFile` on the kept
   ends. This also removed the need for `KEY_EVENT_RECORD`/`CHAR_INFO` entirely.
2. **`use windows::core::*` glob shadowed `std::result::Result`.** `windows::core::Result<T>`
   has one generic parameter and silently replaced every `Result<T, TransportError>`
   return type in the file, causing ~15 of the 42 errors (E0107/E0053 "expected
   `TransportError`, found `windows::core::Error`"). Fixed by dropping the glob
   import and only importing the specific windows types actually used.
3. **Missing/misplaced Win32 feature modules.** `PROC_THREAD_ATTRIBUTE_LIST`,
   `STARTUPINFOW`, `CreateProcessW`, `CREATE_UNICODE_ENVIRONMENT`, etc. live in
   `Win32_System_Threading` in windows 0.58, not `Win32_System_WindowsProgramming`
   as the draft assumed. Cargo.toml features corrected to:
   `Win32_Foundation`, `Win32_Security`, `Win32_System_Console`,
   `Win32_System_Threading`, `Win32_System_Pipes`, `Win32_Storage_FileSystem`,
   `Win32_System_IO`.
4. **API shape mismatches specific to 0.58** (verified by reading the vendored
   source under `~/.cargo/registry/.../windows-0.58.0/src/Windows/Win32/...`,
   not guessed):
   - `CreatePseudoConsole(size, hinput, houtput, flags) -> Result<HPCON>` takes
     the two HANDLEs **by value** and returns the HPCON directly — it does not
     write an out-handle, unlike the draft's `&mut handle_out` param.
   - `HANDLE(pub *mut c_void)`, not `HANDLE(isize)` — `HANDLE(0)` doesn't
     type-check; use `HANDLE::default()`.
   - `InitializeProcThreadAttributeList` in 0.58 takes plain
     `LPPROC_THREAD_ATTRIBUTE_LIST` / `u32` / `u32` (no `Option<...>` wrapping,
     unlike newer windows-rs versions the draft seems to have modeled after).
   - `LPPROC_THREAD_ATTRIBUTE_LIST` is a newtype `(pub *mut c_void)`, built via
     `LPPROC_THREAD_ATTRIBUTE_LIST(ptr)`.
   - `KEY_EVENT_RECORD_0` (not `KEY_EVENT_RECORD_uChar_0`) — moot now since the
     redesign no longer touches console input-record APIs at all.
5. **Error-type boundary.** Introduced a local `io_err(context, e) -> TransportError`
   helper instead of relying on `?` auto-conversion from `windows::core::Error`
   (which has no `From<TransportError>`, and shouldn't — ownership direction is
   the other way). Every Win32 call result is explicitly `.map_err(|e| io_err(...))`'d
   at the boundary.
6. Added proper resource cleanup: `TerminateProcess`/`CloseHandle` on the child
   process and thread handles, and `CloseHandle` on both pipe ends we keep,
   mirrored in `Drop` and `disconnect()`.

### Build log excerpts

Before fix: `cargo build --package horn-console --target x86_64-pc-windows-gnu`
→ **42 errors** (E0053, E0107, E0271, E0277, E0308, E0422, E0425) — full log
captured during triage, discarded after fix since all referenced errors are
resolved and superseded by this report.

After fix:
```
   Compiling horn-console v0.1.0 (.../crates/horn-console)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.11s
```
0 errors, 0 warnings (after removing one `unused_mut` warning).

Native test output:
```
running 7 tests
test tests::test_console_config_defaults ... ok
test tests::test_console_shell_debug ... ok
test tests::test_console_shell_executable ... ok
test tests::test_resize_returns_error_stub ... ok
test tests::test_trait_object_holds ... ok
test tests::test_connect_fails_on_non_windows ... ok
test tests::test_send_fails_when_not_connected ... ok

test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

## Caveat / what's NOT verified

Cross-compilation only proves the Windows code **compiles** against the real
Win32 API surface (correct types, correct signatures, correct feature flags).
It does **not** prove the ConPTY logic is correct at runtime (pipe handle
lifetime, attribute-list byte layout, actual child-process spawn behavior) —
that can only be verified by running the built `.exe` on real Windows. This is
an architecture decision accepted up front (per TRD v0.3 / dev-machine
constraints): no Windows VM available, so cross-compile-cleanliness is the
local acceptance bar, and real-hardware verification is deferred to a later
manual QA pass once a Windows machine is available.

## Files touched

- `Cargo.toml` (workspace root) — added `crates/horn-console` to `members`.
- `crates/horn-console/Cargo.toml` — new crate manifest.
- `crates/horn-console/src/lib.rs` — `ConsoleConfig`, `ConsoleShell`, platform
  module re-exports, 7 unit tests.
- `crates/horn-console/src/console_transport_stub.rs` — non-Windows stub.
- `crates/horn-console/src/console_transport_windows.rs` — real ConPTY impl
  (rewritten by architect after subagent draft failed cross-compile).
- `crates/horn-transport/src/lib.rs` — added public re-exports of
  `Transport`/`TransportEvent` consumed by `horn-console`.
- `docs/phase1-console-report.md` — this file.
