//! Horn Transport — protocol-agnostic transport abstraction with a serial-port implementation.
//!
//! # Example
//! ```ignore
//! use horn_transport::{SerialConfig, SerialTransport, Transport, available_ports};
//! let cfg = SerialConfig::default();
//! let ports = available_ports()?;  // list available COM ports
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

    /// Event pushed through the receiver channel.
    #[derive(Debug)]
    pub enum TransportEvent {
        /// Raw bytes received from the device.
        Data(Vec<u8>),
        /// Connection status changed.
        StatusChanged(ConnectionStatus),
        /// Non-fatal error or diagnostic message.
        Error(String),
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
    ///
    /// The port is stored as an `Option<PortHandle>` — a single OS-level FD
    /// shared via Arc for interior mutability between the async send path
    /// and the blocking reader thread.
    pub struct SerialTransport {
        config: SerialConfig,
        /// Port handle (created in connect(), dropped in disconnect()).
        port: Option<PortHandle>,
        connected: AtomicBool,
        /// Wrap receiver in Option so mem::take/replace work (receiver moved out on first take).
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

        /// Build and open a serial port from config (blocking I/O),
        /// then wrap in Arc<Mutex<>> for shared access.
        fn open_and_share(&self) -> Result<PortHandle, TransportError> {
            let cfg = &self.config;
            // serialport::new().open() returns a TTYPort on macOS.
            // We box it as dyn SerialPort and wrap in Arc<Mutex<>> for sharing.
            let boxed: Box<dyn serialport::SerialPort> = serialport::new(&cfg.port_name, cfg.baud_rate)
                .data_bits(cfg.data_bits.into())
                .parity(cfg.parity.into())
                .stop_bits(cfg.stop_bits.into())
                .flow_control(cfg.flow_control.into())
                .open()
                .map_err(|e| TransportError::Io(e.to_string()))?;
            Ok(PortHandle(Arc::new(Mutex::new(boxed))))
        }

        /// Send data through the port (pattern-match on Arc for interior mutability).
        fn send_port(port: &Option<PortHandle>, data: &[u8]) -> TransportResult<()> {
            if let Some(PortHandle(arc)) = port {
                let mut p = arc.lock().map_err(|e| TransportError::Io(e.to_string()))?;
                // Method calls on Box<dyn SerialPort> go through vtable dispatch —
                // no concrete-type resolution needed. Arc + Mutex just give interior mutability.
                let _written = (*p).write(data).map_err(|e| TransportError::Io(e.to_string()))?;
                Ok(())
            } else {
                Err(TransportError::NotConnected)
            }
        }

        /// Read data from the port (pattern-match on Arc for interior mutability).
        fn read_port(port: &Option<PortHandle>, buf: &mut [u8]) -> TransportResult<usize> {
            if let Some(PortHandle(arc)) = port {
                let mut p = arc.lock().map_err(|e| TransportError::Io(e.to_string()))?;
                let n = (*p).read(buf).map_err(|e| TransportError::Io(e.to_string()))?;
                Ok(n)
            } else {
                Err(TransportError::NotConnected)
            }
        }

        /// Set read timeout on the port.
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

            // Signal Connecting.
            let _ = self.tx.send(TransportEvent::StatusChanged(ConnectionStatus::Connecting)).await;

            // Open the serial port (blocking I/O), wrap in Arc<Mutex<>> for shared access.
            let handle = self.open_and_share()?;
            // Clone the Arc before storing — background reader needs its own reference.
            let shared_arc = handle.0.clone();

            self.port = Some(handle);
            self.connected.store(true, Ordering::SeqCst);

            // Signal Connected.
            let _ = self.tx.send(TransportEvent::StatusChanged(ConnectionStatus::Connected)).await;

            // Spawn background reader thread (blocking I/O).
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
                            // Set a short read timeout so we can exit promptly.
                            if reader.set_timeout(std::time::Duration::from_millis(100)).is_ok() {
                                if let Ok(n) = reader.read(&mut buf) {
                                    if n > 0 {
                                        let data: Vec<u8> = buf[..n].to_vec();
                                        // Non-blocking send — drop silently if receiver gone.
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
            // One-time return: first caller gets ownership, subsequent calls get None.
            self.receiver.take()
        }

        fn disconnect(&mut self) {
            if self.connected.swap(false, Ordering::SeqCst) {
                // Drop port handle — closes serial port, reader thread will exit on next read iteration.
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

        /// Test: SerialConfig builds with correct default values.
        #[test]
        fn test_serial_config_defaults() {
            let cfg = SerialConfig::default();
            assert_eq!(cfg.baud_rate, 115_200);
            assert_eq!(cfg.data_bits, SerialDataBits::Eight);
            assert_eq!(cfg.parity, SerialParity::None);
            assert_eq!(cfg.stop_bits, SerialStopBits::One);
            assert_eq!(cfg.flow_control, SerialFlowControl::None);
        }

        /// Test: TransportError Display messages are correct.
        #[test]
        fn test_transport_error_display() {
            let io_err = TransportError::Io("device busy".to_string());
            assert_eq!(format!("{io_err}"), "I/O error: device busy");

            let not_conn = TransportError::NotConnected;
            assert_eq!(format!("{not_conn}"), "transport is not connected");

            let already = TransportError::AlreadyConnected;
            assert_eq!(format!("{already}"), "transport is already connected");
        }

        /// Test: dyn Trait object can hold SerialTransport (type-level validation).
        #[test]
        fn test_trait_object_holds() {
            let cfg = SerialConfig::default();
            let _st: Box<dyn Transport> = Box::new(SerialTransport::new(cfg));
            // Validate Sized via size_of — Box<dyn Trait> is a thin pointer.
            let sz: usize = std::mem::size_of::<Box<dyn Transport>>();
            assert_eq!(sz, 16); // data ptr + vtable ptr on 64-bit
        }

        /// Verify port enumeration doesn't panic (may return empty list on CI).
        #[test]
        fn test_port_listing() {
            let ports = super::available_ports();
            assert!(ports.is_ok(), "port listing must not error");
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
pub use trait_def::{Transport, TransportEvent};
