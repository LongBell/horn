//! Horn core library.
//!
//! Session profile management, secure secret storage (Windows DPAPI),
//! and terminal rendering engine.

pub mod prelude {}
pub mod session;

// Platform-specific secure store module.
// Both `secure_store_windows.rs` and `secure_store_stub.rs` export
// `protect_secret()` and `unprotect_secret()` with the same signature,
// so callers never need to branch on platform.
#[cfg(windows)]
mod secure_store_windows;

#[cfg(not(windows))]
mod secure_store_stub;

pub use session::{ConnectionKind, SecureStoreError, SessionProfile, SessionStore};
#[cfg(windows)]
pub use secure_store_windows::{protect_secret, unprotect_secret};
#[cfg(not(windows))]
pub use secure_store_stub::{protect_secret, unprotect_secret};
