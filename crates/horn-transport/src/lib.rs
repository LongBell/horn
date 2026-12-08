//! Horn Transport — protocol-agnostic transport abstraction with serial-port and pseudo-console implementations.
//!
//! # Example
//! ```ignore
//! use horn_transport::{SerialConfig, SerialTransport, ConsoleConfig, ConsoleShell, Transport};
//! let cfg = ConsoleConfig::builder().shell(ConsoleShell::PowerShell).build();
//! // let mut transport = ConsoleTransport::new(cfg);
//! ```

// ═══════════════ Connection Status ═══════════════
mod connection_status {
    /// Connection lifecycle states.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ConnectionStatus {
        Disconnected,
        Connecting,
        Connected,
    }
}

// ═══════════════ Error Types (thiserror-backed) ═══════════════
mod error {
    /// Unified transport error type.
    #[derive(thiserror::Error, Debug)]
    pub enum TransportError {
        #[error("I/O error: {0}")]
        Io(String),

        #[error("transport is not connected")]
        NotConnected,

        #[error("transport is already connected")]
        AlreadyConnected,
    }

    /// Type alias for convenience throughout the crate.
    pub type TransportResult<T> = Result<T, TransportError>;
}

// ═══════════════ Core Trait ═══════════════
mod trait_def {
    use super::connection_status::ConnectionStatus;
    use super::error::TransportResult;
    use tokio::sync::mpsc;

    #[async_trait::async_trait]
    /// Core abstraction that all transport back-ends must implement.
    /// UI and Terminal Engine interact only with this trait.
    pub trait Transport: Send {
        /// Open a connection to the remote device.
        async fn connect(&mut self) -> TransportResult<()>;

        /// Send raw bytes to the connected device.
        async fn send(&mut self, data: &[u8]) -> TransportResult<()>;

        /// Consume this transport and return a receiver for incoming events.
        /// Must be called exactly once — subsequent calls return `None`.
        fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>>;

        /// Gracefully close the connection (drop receiver).
        fn disconnect(&mut self);
    }

    /// One-shot responder for an interactive `HostKeyUnknown` prompt.
    ///
    /// The UI layer calls `.respond(true)` to trust the key (and persist it
    /// to known_hosts) or `.respond(false)` to reject the connection.
    /// Dropping it without responding is treated as a rejection.
    pub struct HostKeyResponder(pub(crate) tokio::sync::oneshot::Sender<bool>);

    impl HostKeyResponder {
        /// Resolve the pending decision. `accept = true` trusts the key.
        pub fn respond(self, accept: bool) {
            let _ = self.0.send(accept);
        }
    }

    impl std::fmt::Debug for HostKeyResponder {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("HostKeyResponder(..)")
        }
    }

    /// Event pushed through the receiver channel.
    #[derive(Debug)]
    pub enum TransportEvent {
        /// Raw bytes received from the device.
        Data(Vec<u8>),
        /// Connection status changed.
        StatusChanged(ConnectionStatus),
        /// Non-fatal error or diagnostic message.
        Error(String),
        /// SSH host key seen for the first time (TOFU).
        ///
        /// `respond` is `Some(..)` when a human decision is required (no
        /// `HORN_SSH_TOFU_ACCEPT` auto-accept in effect) — the UI must call
        /// `.respond(true/false)` on it, or the connection is rejected once
        /// the responder is dropped. `respond` is `None` when the key was
        /// already auto-trusted; this variant is then purely informational.
        HostKeyUnknown {
            host: String,
            port: u16,
            fingerprint: String,
            respond: Option<HostKeyResponder>,
        },
    }
}

// ═══════════════ Serial Config (enum + struct) ═══════════════
mod serial {
    use serde::{Deserialize, Serialize};

    /// Data bits.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum SerialDataBits {
        Five,
        Six,
        Seven,
        Eight,
    }

    /// Parity mode.
    /// serialport v4 only exposes None / Odd / Even; Mark and Space are kept
    /// for API completeness (they fall back to None).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum SerialParity {
        None,
        Odd,
        Even,
        Mark,
        Space,
    }

    /// Stop bits.
    /// serialport v4 only exposes One / Two; OnePointFive is kept for API
    /// completeness (falls back to One).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum SerialStopBits {
        One,
        Two,
        OnePointFive,
    }

    /// Flow-control mode.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum SerialFlowControl {
        None,
        Hardware, // RTS/CTS
        Software, // XON/XOFF
    }

    impl From<SerialDataBits> for serialport::DataBits {
        fn from(db: SerialDataBits) -> Self {
            match db {
                SerialDataBits::Five => serialport::DataBits::Five,
                SerialDataBits::Six => serialport::DataBits::Six,
                SerialDataBits::Seven => serialport::DataBits::Seven,
                SerialDataBits::Eight => serialport::DataBits::Eight,
            }
        }
    }

    impl From<SerialParity> for serialport::Parity {
        fn from(p: SerialParity) -> Self {
            match p {
                SerialParity::None => serialport::Parity::None,
                SerialParity::Odd => serialport::Parity::Odd,
                SerialParity::Even => serialport::Parity::Even,
                // serialport v4 does not have Mark/Space
                SerialParity::Mark | SerialParity::Space => serialport::Parity::None,
            }
        }
    }

    impl From<SerialStopBits> for serialport::StopBits {
        fn from(sb: SerialStopBits) -> Self {
            match sb {
                SerialStopBits::One => serialport::StopBits::One,
                SerialStopBits::Two => serialport::StopBits::Two,
                // serialport v4 does not have OnePointFive
                SerialStopBits::OnePointFive => serialport::StopBits::One,
            }
        }
    }

    impl From<SerialFlowControl> for serialport::FlowControl {
        fn from(fc: SerialFlowControl) -> Self {
            match fc {
                SerialFlowControl::None => serialport::FlowControl::None,
                SerialFlowControl::Hardware => serialport::FlowControl::Hardware,
                SerialFlowControl::Software => serialport::FlowControl::Software,
            }
        }
    }

    /// UART connection parameters.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SerialConfig {
        pub port_name: String,
        pub baud_rate: u32,
        pub data_bits: SerialDataBits,
        pub parity: SerialParity,
        pub stop_bits: SerialStopBits,
        pub flow_control: SerialFlowControl,
    }

    impl Default for SerialConfig {
        fn default() -> Self {
            Self {
                port_name: String::new(),
                baud_rate: 115_200,
                data_bits: SerialDataBits::Eight,
                parity: SerialParity::None,
                stop_bits: SerialStopBits::One,
                flow_control: SerialFlowControl::None,
            }
        }
    }
}

// ═══════════════ Console Config ═══════════════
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

// ═══════════════ SerialTransport Implementation ═══════════════
mod serial_transport {
    use super::connection_status::ConnectionStatus;
    use super::error::{TransportError, TransportResult};
    use super::serial::SerialConfig;
    use super::trait_def::{Transport, TransportEvent};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    /// A serial-port transport backed by the `serialport` crate.
    pub struct SerialTransport {
        config: SerialConfig,
        port: Option<PortHandle>,
        connected: AtomicBool,
        receiver: Option<mpsc::Receiver<TransportEvent>>,
        tx: mpsc::Sender<TransportEvent>,
    }

    /// Opaque handle for the underlying serial port.
    struct PortHandle(Arc<Mutex<Box<dyn serialport::SerialPort>>>);

    impl SerialTransport {
        /// Create a new `SerialTransport` from the given config.
        pub fn new(config: SerialConfig) -> Self {
            let (tx, rx) = mpsc::channel::<TransportEvent>(256);
            SerialTransport {
                config,
                port: None,
                connected: AtomicBool::new(false),
                receiver: Some(rx),
                tx,
            }
        }

        /// List all available serial ports on the system.
        pub fn list_ports() -> Result<Vec<serialport::SerialPortInfo>, TransportError> {
            serialport::available_ports()
                .map_err(|e| TransportError::Io(e.to_string()))
        }

        /// Build and open a serial port from config (blocking I/O).
        fn open_and_share(&self) -> Result<PortHandle, TransportError> {
            let cfg = &self.config;
            let boxed: Box<dyn serialport::SerialPort> = serialport::new(&cfg.port_name, cfg.baud_rate)
                .data_bits(cfg.data_bits.into())
                .parity(cfg.parity.into())
                .stop_bits(cfg.stop_bits.into())
                .flow_control(cfg.flow_control.into())
                .open()
                .map_err(|e| TransportError::Io(e.to_string()))?;
            Ok(PortHandle(Arc::new(Mutex::new(boxed))))
        }

        fn send_port(port: &Option<PortHandle>, data: &[u8]) -> TransportResult<()> {
            if let Some(PortHandle(arc)) = port {
                let mut p = arc.lock().map_err(|e| TransportError::Io(e.to_string()))?;
                let _written = (*p).write(data).map_err(|e| TransportError::Io(e.to_string()))?;
                Ok(())
            } else {
                Err(TransportError::NotConnected)
            }
        }

        fn read_port(port: &Option<PortHandle>, buf: &mut [u8]) -> TransportResult<usize> {
            if let Some(PortHandle(arc)) = port {
                let mut p = arc.lock().map_err(|e| TransportError::Io(e.to_string()))?;
                let n = (*p).read(buf).map_err(|e| TransportError::Io(e.to_string()))?;
                Ok(n)
            } else {
                Err(TransportError::NotConnected)
            }
        }

        fn set_timeout_port(port: &Option<PortHandle>, ms: std::time::Duration) -> TransportResult<()> {
            if let Some(PortHandle(arc)) = port {
                let mut p = arc.lock().map_err(|e| TransportError::Io(e.to_string()))?;
                (*p).set_timeout(ms).map_err(|e| TransportError::Io(e.to_string()))?;
                Ok(())
            } else {
                Err(TransportError::NotConnected)
            }
        }
    }

    #[async_trait::async_trait]
    impl Transport for SerialTransport {
        async fn connect(&mut self) -> TransportResult<()> {
            if self.connected.load(Ordering::SeqCst) {
                return Err(TransportError::AlreadyConnected);
            }

            let _ = self.tx.send(TransportEvent::StatusChanged(ConnectionStatus::Connecting)).await;

            let handle = self.open_and_share()?;
            let shared_arc = handle.0.clone();

            self.port = Some(handle);
            self.connected.store(true, Ordering::SeqCst);

            let _ = self.tx.send(TransportEvent::StatusChanged(ConnectionStatus::Connected)).await;

            let stop_flag = Arc::new(AtomicBool::new(false));
            let tx_for_reader = self.tx.clone();
            let shared_reader = shared_arc.clone();

            std::thread::Builder::new()
                .name("serial-reader".into())
                .spawn(move || {
                    if let Ok(mut reader) = shared_reader.lock() {
                        let mut buf = [0u8; 4096];
                        loop {
                            if stop_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            if reader.set_timeout(std::time::Duration::from_millis(100)).is_ok() {
                                if let Ok(n) = reader.read(&mut buf) {
                                    if n > 0 {
                                        let data: Vec<u8> = buf[..n].to_vec();
                                        let _ = tx_for_reader.try_send(TransportEvent::Data(data));
                                    }
                                }
                            }
                        }
                    }
                })
                .map_err(|e| TransportError::Io(e.to_string()))?;

            Ok(())
        }

        async fn send(&mut self, data: &[u8]) -> TransportResult<()> {
            if !self.connected.load(Ordering::SeqCst) {
                return Err(TransportError::NotConnected);
            }
            Self::send_port(&self.port, data)
        }

        fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>> {
            self.receiver.take()
        }

        fn disconnect(&mut self) {
            if self.connected.swap(false, Ordering::SeqCst) {
                self.port.take();
            }
        }
    }

    /// Standalone helper: list available serial ports.
    pub fn available_ports() -> Result<Vec<serialport::SerialPortInfo>, TransportError> {
        SerialTransport::list_ports()
    }

    // ── Tests ────────────────────────────────────────────────────────
    #[cfg(test)]
    mod tests {
        use super::super::error::TransportError;
        use super::super::serial::{
            SerialConfig, SerialDataBits, SerialFlowControl, SerialParity, SerialStopBits,
        };
        use super::super::trait_def::Transport;
        use super::SerialTransport;

        #[test]
        fn test_serial_config_defaults() {
            let cfg = SerialConfig::default();
            assert_eq!(cfg.baud_rate, 115_200);
            assert_eq!(cfg.data_bits, SerialDataBits::Eight);
            assert_eq!(cfg.parity, SerialParity::None);
            assert_eq!(cfg.stop_bits, SerialStopBits::One);
            assert_eq!(cfg.flow_control, SerialFlowControl::None);
        }

        #[test]
        fn test_transport_error_display() {
            let io_err = TransportError::Io("device busy".to_string());
            assert_eq!(format!("{io_err}"), "I/O error: device busy");

            let not_conn = TransportError::NotConnected;
            assert_eq!(format!("{not_conn}"), "transport is not connected");

            let already = TransportError::AlreadyConnected;
            assert_eq!(format!("{already}"), "transport is already connected");
        }

        #[test]
        fn test_trait_object_holds() {
            let cfg = SerialConfig::default();
            let _st: Box<dyn Transport> = Box::new(SerialTransport::new(cfg));
            let sz: usize = std::mem::size_of::<Box<dyn Transport>>();
            assert_eq!(sz, 16);
        }

        #[test]
        fn test_port_listing() {
            let ports = super::available_ports();
            assert!(ports.is_ok(), "port listing must not error");
        }
    }
}

// ═══════════════ ConsoleTransport Implementation (platform-conditional) ═══════════════

#[cfg(windows)]
mod console_transport_windows;
#[cfg(not(windows))]
mod console_transport_stub;

// ═══════════════ SshTransport Implementation ═══════════════
mod ssh_known_hosts;
mod ssh_types;
mod ssh_handler;
mod ssh_transport;

pub use ssh_known_hosts::{default_known_hosts_path, KnownHostEntry, KnownHostsStore};
pub use ssh_types::{SshAuth, SshError};
pub use ssh_transport::SshTransport;

// ── Tests ────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests {
    use super::error::TransportError;
    use super::trait_def::Transport;
    use super::{ConsoleConfig, ConsoleShell, ConsoleTransport};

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

    /// Test: send() fails when not connected (stub).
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

// ════════════════════════════════════════════════════════════
// Public re-exports at crate root — users only need this
// ════════════════════════════════════════════════════════════
pub use connection_status::ConnectionStatus;
pub use error::{TransportError, TransportResult};
pub use serial::{SerialConfig, SerialDataBits, SerialFlowControl, SerialParity, SerialStopBits};
pub use serial_transport::{available_ports, SerialTransport};
pub use trait_def::{HostKeyResponder, Transport, TransportEvent};

// Console types (always available; real implementation on Windows, stub elsewhere).
// Console type re-export from conditional module (real on Windows, stub elsewhere).
#[cfg(windows)]
pub use console_transport_windows::ConsoleTransport;
#[cfg(not(windows))]
pub use console_transport_stub::ConsoleTransport;
