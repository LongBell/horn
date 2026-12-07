//! Stub ConsoleTransport — only compiles on non-Windows.
//!
//! connect() returns `TransportError::Io("ConPTY only supported on Windows")`
//! so that cross-platform builds succeed, but no pseudo-console can be created.

use horn_transport::{Transport, TransportEvent, TransportError};
use tokio::sync::mpsc;

/// ConsoleTransport stub for non-Windows platforms.
pub struct ConsoleTransport;

impl ConsoleTransport {
    /// Create a new ConsoleTransport with the given config.
    pub fn new(_config: crate::ConsoleConfig) -> Self { Self }

    /// Resize is a no-op on stub (ConPTY APIs not available).
    #[allow(unused_variables)]
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TransportError> {
        Err(TransportError::Io("ConPTY only supported on Windows".into()))
    }
}

#[async_trait::async_trait]
impl Transport for ConsoleTransport {
    async fn connect(&mut self) -> Result<(), TransportError> {
        Err(TransportError::Io("ConPTY only supported on Windows".into()))
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::NotConnected)
    }

    fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>> {
        // Return a channel with no sender so the consumer sees immediate close.
        let (_tx, rx) = mpsc::channel(16);
        Some(rx)
    }

    fn disconnect(&mut self) {
        // No-op — nothing was opened.
    }
}
