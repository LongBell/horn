//! ConsoleTransport stub — compiles on non-Windows platforms only.
//!
//! Connect() returns `TransportError::Io("ConPTY only supported on Windows")`
//! so that cross-platform builds succeed, but no pseudo-console can be created.

use super::trait_def::{Transport, TransportEvent};
use super::error::TransportError;
use tokio::sync::mpsc;

/// ConsoleTransport stub for non-Windows platforms.
pub struct ConsoleTransport {
    receiver: Option<mpsc::Receiver<TransportEvent>>,
}

impl ConsoleTransport {
    /// Create a new ConsoleTransport with the given config.
    pub fn new(_config: crate::ConsoleConfig) -> Self {
        let (_tx, rx) = mpsc::channel::<TransportEvent>(16);
        Self { receiver: Some(rx) }
    }

    /// Resize is a no-op on stub (ConPTY APIs not available).
    #[allow(unused_variables)]
    pub fn resize(&mut self, _cols: u16, _rows: u16) -> Result<(), TransportError> {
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
        self.receiver.take()
    }

    fn disconnect(&mut self) {
        // No-op — nothing was opened.
        self.receiver.take();
    }
}
