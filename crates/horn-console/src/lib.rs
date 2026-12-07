//! horn-console — Windows ConPTY pseudo-console transport.
//!
//! On Windows this creates a pseudo-console via `CreatePseudoConsole`,
//! launches a shell process (`cmd.exe` / `powershell.exe`) inside it, and
//! streams I/O through anonymous pipes on top of the async Tokio runtime.
//!
//! On non-Windows platforms a stub is provided so that the crate compiles
//! cross-platform; connect() returns an error because ConPTY requires Windows 10+.

// These imports are required for cross-platform compilation even though
// `cargo clippy` on macOS reports them as "unused" — they're needed when
// compiled for `cfg(windows)` targets.
#[allow(unused_imports)]
use horn_transport::{Transport, TransportEvent, TransportError, TransportResult, ConnectionStatus};

// ─── Config Types (platform-independent) ──────────────────────────

/// Which shell to launch inside the pseudo-console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleShell {
    /// `%SystemRoot%\system32\cmd.exe` (default)
    Cmd,
    /// `%SystemRoot%\system32\WindowsPowerShell\v1.0\powershell.exe`
    PowerShell,
    /// Custom executable path or name (may include arguments).
    Custom(String),
}

impl Default for ConsoleShell {
    fn default() -> Self { Self::Cmd }
}

impl ConsoleShell {
    /// Return the actual executable to launch.
    pub fn executable(&self) -> &str {
        match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell.exe",
            Self::Custom(cmd) => cmd,
        }
    }

    /// Returns the human-readable name.
    pub fn name(&self) -> &str {
        match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell.exe",
            Self::Custom(c) => c,
        }
    }
}

/// Configuration for ConsoleTransport (ConPTY pseudo-console).
#[derive(Debug, Clone)]
pub struct ConsoleConfig {
    /// Shell to launch. Defaults to `Cmd` (cmd.exe).
    pub shell: ConsoleShell,
    /// Initial console width in characters. Default 120.
    pub initial_cols: u16,
    /// Initial console height in characters. Default 40.
    pub initial_rows: u16,
    /// Codepage number for the console (e.g. 65001 = UTF-8, 936 = GBK, 437 = OEM-US).
    /// If `None`, uses the system default codepage.
    pub codepage: Option<u32>,
}

impl Default for ConsoleConfig {
    fn default() -> Self {
        Self {
            shell: ConsoleShell::default(),
            initial_cols: 120,
            initial_rows: 40,
            codepage: None,
        }
    }
}

// ─── Platform-specific transport implementation ───────────────────

#[cfg(windows)]
mod console_transport_windows;
#[cfg(not(windows))]
mod console_transport_stub;

/// The platform-specific ConsoleTransport implementation.
#[cfg(windows)]
pub use console_transport_windows::ConsoleTransport;
#[cfg(not(windows))]
pub use console_transport_stub::ConsoleTransport;

// ─── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use horn_transport::Transport;

    /// Test: ConsoleConfig builds with correct default values.
    #[test]
    fn test_console_config_defaults() {
        let cfg = ConsoleConfig::default();
        assert_eq!(cfg.shell, ConsoleShell::Cmd);
        assert_eq!(cfg.initial_cols, 120);
        assert_eq!(cfg.initial_rows, 40);
        assert!(cfg.codepage.is_none());
    }

    /// Test: ConsoleShell enum → executable name mapping.
    #[test]
    fn test_console_shell_executable() {
        let cmd = ConsoleShell::Cmd;
        assert_eq!(cmd.executable(), "cmd.exe");
        assert_eq!(cmd.name(), "cmd.exe");

        let ps = ConsoleShell::PowerShell;
        assert_eq!(ps.executable(), "powershell.exe");
        assert_eq!(ps.name(), "powershell.exe");

        let custom = ConsoleShell::Custom("pwsh --nologo".into());
        assert_eq!(custom.executable(), "pwsh --nologo");
        assert_eq!(custom.name(), "pwsh --nologo");
    }

    /// Test: ConsoleTransport can be boxed as dyn Transport (type-level validation).
    #[test]
    fn test_trait_object_holds() {
        let cfg = ConsoleConfig::default();
        let _ct: Box<dyn Transport> = Box::new(ConsoleTransport::new(cfg));
        // Validate Sized via size_of — Box<dyn Trait> is a thin pointer.
        let sz: usize = std::mem::size_of::<Box<dyn Transport>>();
        assert_eq!(sz, 16); // data ptr + vtable ptr on 64-bit
    }

    /// Test: On non-Windows platforms, connect() returns an error.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn test_connect_fails_on_non_windows() {
        let cfg = ConsoleConfig::default();
        let mut ct = ConsoleTransport::new(cfg);
        let result = ct.connect().await;
        assert!(result.is_err());
        match result {
            Err(TransportError::Io(msg)) => {
                assert_eq!(msg, "ConPTY only supported on Windows");
            }
            other => panic!("Expected Io error, got: {other:?}"),
        }
    }

    /// Test: send() fails when not connected.
    #[tokio::test]
    async fn test_send_fails_when_not_connected() {
        let cfg = ConsoleConfig::default();
        let mut ct = ConsoleTransport::new(cfg);
        let result = ct.send(b"hello").await;
        assert!(result.is_err());
        match result {
            Err(TransportError::NotConnected) => {}
            other => panic!("Expected NotConnected, got: {other:?}"),
        }
    }

    /// Test: ConsoleShell debug formatting.
    #[test]
    fn test_console_shell_debug() {
        let cmd = ConsoleShell::Cmd;
        assert!(format!("{cmd:?}").contains("Cmd"));

        let ps = ConsoleShell::PowerShell;
        assert!(format!("{ps:?}").contains("PowerShell"));

        let custom = ConsoleShell::Custom("my-shell".into());
        assert!(format!("{custom:?}").contains("Custom"));
    }

    /// Test: resize returns error when not connected (stub).
    #[test]
    fn test_resize_returns_error_stub() {
        let cfg = ConsoleConfig::default();
        let mut ct = ConsoleTransport::new(cfg);
        let result = ct.resize(80, 24);
        assert!(result.is_err());
        match result {
            Err(TransportError::Io(msg)) => {
                assert_eq!(msg, "ConPTY only supported on Windows");
            }
            other => panic!("Expected Io error from resize stub, got: {other:?}"),
        }
    }
}
