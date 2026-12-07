//! ConsoleTransport — Windows ConPTY pseudo-console transport.
//!
//! Uses CreatePseudoConsole / ResizePseudoConsole / ClosePseudoConsole,
//! CreateProcessW (via STARTUPINFOEXW with PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE),
//! ReadConsoleOutputW for stdout, and WriteConsoleInputW for stdin.

use horn_transport::{Transport, TransportEvent, TransportError};
use tokio::sync::mpsc;
use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::System::Console::*,
    Win32::System::Threading::*,
};

/// Opaque handle for the pseudo-console.
/// HPCON in the Windows API is a typedef for HANDLE (*mut c_void), but we store
/// it as *mut c_void internally to avoid unnecessary pointer arithmetic.
type ConHandle = *mut core::ffi::c_void;

/// ConsoleTransport backed by a Windows ConPTY pseudo-console.
pub struct ConsoleTransport {
    config: crate::ConsoleConfig,
    /// The pseudo-console handle (HPCON), stored as raw pointer.
    console: Option<ConHandle>,
    /// Child process ID (stored for potential future use).
    child_pid: Option<u32>,
    /// Flag to signal the background reader thread to stop.
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Join handle for the output reader thread, dropped on disconnect.
    _reader_thread: Option<std::thread::JoinHandle<()>>,
    /// mpsc channel for transport events.
    receiver: Option<mpsc::Receiver<TransportEvent>>,
    tx: mpsc::Sender<TransportEvent>,
    connected: std::sync::atomic::AtomicBool,
}

unsafe impl Send for ConsoleTransport {}
unsafe impl Sync for ConsoleTransport {}

impl ConsoleTransport {
    /// Create a new ConsoleTransport with the given config.
    pub fn new(config: crate::ConsoleConfig) -> Self {
        let (tx, rx) = mpsc::channel::<TransportEvent>(256);
        Self {
            config,
            console: None,
            child_pid: None,
            running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            _reader_thread: None,
            receiver: Some(rx),
            tx,
            connected: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Resize the pseudo-console to the given dimensions.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TransportError> {
        let con = self.console.ok_or(TransportError::NotConnected)?;
        // SAFETY: con is a valid HPCON from CreatePseudoConsole.
        unsafe {
            ResizePseudoConsole(HPCON(con), COORD { X: cols as i16, Y: rows as i16 })
                .map_err(|e| TransportError::Io(e.to_string()))?;
        }
        Ok(())
    }

    /// Build a wide (UTF-16) null-terminated string from an ASCII/UTF-8 path.
    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    // ── Child process creation ───────────────────────────────────────

    /// Start the child shell process inside the pseudo-console.
    fn start_process(&mut self, con: ConHandle) -> Result<(), TransportError> {
        let cmd_wide = Self::to_wide(self.config.shell.executable());

        // Initialize PROC_THREAD_ATTRIBUTE_LIST to hold the PSEUDOCONSOLE attribute.
        let mut attr_size: usize = 0;
        unsafe {
            if InitializeProcThreadAttributeList(
                None,
                1,          // only one attribute: PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE
                0,
                &mut attr_size,
            )
            .is_err()
            {
                return Err(TransportError::Io(
                    "InitializeProcThreadAttributeList(first) failed".into(),
                ));
            }
        }

        let attr_bytes: Box<[u8]> = vec![0u8; attr_size].into_boxed_slice();
        let attr_ptr = attr_bytes.as_ptr() as *mut PROC_THREAD_ATTRIBUTE_LIST;

        // Second call: actually initialize the attribute list.
        unsafe {
            if InitializeProcThreadAttributeList(
                Some(attr_ptr),
                1,
                0,
                &mut attr_size,
            )
            .is_err()
            {
                return Err(TransportError::Io(
                    "InitializeProcThreadAttributeList(second) failed".into(),
                ));
            }
        }

        // Set the PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE attribute.
        let attr = PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize;
        unsafe {
            if UpdateProcThreadAttribute(
                Some(attr_ptr),
                0,
                attr,
                std::mem::transmute(con), // HPCON → void* for lpValue
                std::mem::size_of::<ConHandle>(),
                None,       // lpPreviousValue (optional)
                None,       // lpReturnSize (optional)
            )
            .is_err()
            {
                return Err(TransportError::Io(
                    "UpdateProcThreadAttribute failed".into(),
                ));
            }
        }

        let startup_info = STARTUPINFOWEX {
            cb: std::mem::size_of::<STARTUPINFOWEX>() as u32,
            lpAttributeList: attr_ptr,
            ..Default::default()
        };

        let mut proc_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        // Flags: CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT.
        // We use CREATE_NEW_CONSOLE (0x00000010) so the system creates a real console for us,
        // and then PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE redirects it to our pseudo-console.
        let creation_flags =
            CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | CREATE_NEW_CONSOLE;

        let cmd_wide_owned = cmd_wide.clone();
        unsafe {
            CreateProcessW(
                None,                            // lpApplicationName (use lpCommandLine)
                PWSTR(cmd_wide_owned.as_mut_ptr()), // lpCommandLine  — must be mutable!
                None,                            // lpProcessAttributes
                None,                            // lpThreadAttributes
                false,                           // bInheritHandles (ConPTY attribute handles it)
                creation_flags,
                None,                            // lpEnvironment (inherit parent)
                None,                            // lpCurrentDirectory (inherit parent)
                std::mem::transmute(&startup_info), // lpStartupInfo
                &mut proc_info,                  // lpProcessInformation
            )
            .map_err(|e| {
                DeleteProcThreadAttributeList(attr_ptr);
                TransportError::Io(format!("CreateProcessW failed: {e}"))
            })?;
        }

        // Release the attribute list — no longer needed after CreateProcess.
        unsafe { DeleteProcThreadAttributeList(attr_ptr) };

        self.child_pid = Some(proc_info.dwProcessId);

        Ok(())
    }

    // ── Output reader (background thread) ────────────────────────────

    /// Start a background thread that polls the pseudo-console character buffer.
    fn start_output_reader(&mut self, con: ConHandle) -> Result<(), TransportError> {
        let tx = self.tx.clone();
        let running = self.running.clone();

        // Keep a strong Arc alive for the spawned thread.
        let _guard = self.running.clone();

        let join_handle = std::thread::Builder::new()
            .name("console-output-reader".into())
            .spawn(move || {
                // Allocate output buffer: 4096 CHAR_INFO entries × 4 bytes each = 16 KB.
                const BUFFER_CHARS: usize = 4096;
                let mut buffer: [CHAR_INFO; BUFFER_CHARS] = unsafe { std::mem::zeroed() };

                while running.load(std::sync::atomic::Ordering::SeqCst) {
                    // Read a rectangular region of character attributes.
                    let size = COORD { X: 80, Y: 24 };
                    let mut coord_read = COORD { X: 0, Y: 0 };
                    let mut rect = SMALL_RECT {
                        Left: 0,
                        Top: 0,
                        Right: 79,
                        Bottom: 23,
                    };

                    // SAFETY: con is a valid HPCON (HANDLE) from CreatePseudoConsole.
                    if unsafe {
                        ReadConsoleOutputW(
                            HANDLE(con as isize),  // hConsoleOutput = HPCON as HANDLE
                            &mut buffer[..],
                            size,
                            coord_read,
                            &mut rect,
                        )
                    }
                    .is_ok()
                    {
                        let width = (rect.Right - rect.Left + 1) as usize;
                        let height = (rect.Bottom - rect.Top + 1) as usize;
                        let count = width * height;

                        if count > 0 && count <= BUFFER_CHARS {
                            // SAFETY: CHAR_INFO is a union of u16 types (AsciiChar/UnicodeChar),
                            // both the same size. Reading bytes and converting to chars is safe.
                            let data: Vec<u8> = unsafe {
                                std::slice::from_raw_parts(
                                    buffer.as_ptr() as *const u8,
                                    count * 4, // CHAR_INFO = union(2B) + Attributes(2B)
                                )
                            }
                            .chunks_exact(4)
                            .filter_map(|chunk| {
                                let u16_val = u16::from_le_bytes([chunk[0], chunk[1]]);
                                // Skip non-printable characters (control codes).
                                if u16_val == 0 || u16_val > 127 {
                                    None
                                } else {
                                    Some(u16_val as u8)
                                }
                            })
                            .collect();

                            if !data.is_empty() {
                                let _ = tx.try_send(TransportEvent::Data(data));
                            }
                        }
                    }

                    // 10ms sleep between polls — good balance between latency and CPU.
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            })
            .map_err(|e| TransportError::Io(format!("Failed to spawn output reader: {e}")))?;

        self._reader_thread = Some(join_handle);
        Ok(())
    }

    // ── Input writing (async, from send()) ───────────────────────────

    /// Write raw bytes as keyboard input into the pseudo-console.
    fn write_input(&self, data: &[u8]) -> Result<(), TransportError> {
        let con = self.console.ok_or(TransportError::NotConnected)?;

        for &byte in data {
            // Convert each byte to a KEY_EVENT_RECORD and send via WriteConsoleInputW.
            let key_event = KEY_EVENT_RECORD {
                bKeyDown: true.into(),
                wRepeatCount: 1,
                wVirtualKeyCode: 0,    // automatic mapping from uChar (ANSI)
                wVirtualScanCode: 0,
                uChar: UNICODE_CHAR {
                    UnicodeChar: byte as u16,
                },
                dwControlKeyState: 0,
            };

            let mut events_written: u32 = 0;
            // SAFETY: con is a valid HPCON from CreatePseudoConsole.
            unsafe {
                WriteConsoleInputW(
                    HANDLE(con as isize),      // hConsoleInput = HPCON as HANDLE
                    &[key_event],               // buffer must be slice, not single ref
                    &mut events_written,        // lpNumberOfEventsWritten
                )
                .map_err(|e| {
                    TransportError::Io(format!("WriteConsoleInputW failed: {e}"))
                })?;
            }
        }

        Ok(())
    }
}

// ── Disconnect / Cleanup ──────────────────────────────────────────────

impl ConsoleTransport {
    fn emit(&self, event: TransportEvent) {
        let _ = self.tx.try_send(event);
    }

    /// Close the pseudo-console and terminate all resources.
    fn cleanup(&mut self) {
        // Stop the reader thread.
        self.running.store(false, std::sync::atomic::Ordering::SeqCst);

        // Close the pseudo-console handle.
        if let Some(con) = self.console.take() {
            // SAFETY: con is a valid HPCON from CreatePseudoConsole.
            unsafe { ClosePseudoConsole(HPCON(con)) };
        }

        self._reader_thread = None;
    }
}

// ── Transport Trait Implementation ────────────────────────────────────

#[async_trait::async_trait]
impl Transport for ConsoleTransport {
    async fn connect(&mut self) -> Result<(), TransportError> {
        if self.connected.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::AlreadyConnected);
        }

        // Signal connecting.
        self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connecting));

        // Create the pseudo-console with config dimensions.
        let size = COORD {
            X: self.config.initial_cols as i16,
            Y: self.config.initial_rows as i16,
        };

        // Allocate output handle — ConPTY fills this in.
        let mut con_handle: Option<HANDLE> = None;

        // SAFETY: all params are valid (size coords, null input handle).
        let result: Result<HPCON, Error> = unsafe {
            CreatePseudoConsole(size, HANDLE(0), &mut con_handle, 0)
        };

        match result {
            Ok(hpc) => {
                let con_ptr = hpc.0; // Extract the raw *mut c_void from HPCON.
                self.console = Some(con_ptr);

                // Start the child process inside the pseudo-console.
                self.start_process(con_ptr)?;

                // Store PID for future reference.
                // (already stored in start_process)

                // Start the background output reader.
                self.start_output_reader(con_ptr)?;

                self.connected.store(true, std::sync::atomic::Ordering::SeqCst);
                self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connected));

                Ok(())
            }
            Err(e) => Err(TransportError::Io(format!(
                "CreatePseudoConsole failed: {e}"
            ))),
        }
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), TransportError> {
        if !self.connected.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::NotConnected);
        }

        self.write_input(data)
    }

    fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>> {
        self.receiver.take()
    }

    fn disconnect(&mut self) {
        if self.connected.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.cleanup();
            // Drop the receiver channel to signal that no more events will arrive.
            drop(self.receiver.take());
        }
    }
}

impl Drop for ConsoleTransport {
    fn drop(&mut self) {
        // Ensure resources are released even if disconnect() wasn't called explicitly.
        self.connected.store(false, std::sync::atomic::Ordering::SeqCst);
        self.running.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(con) = self.console.take() {
            // SAFETY: con is a valid HPCON from CreatePseudoConsole.
            unsafe { ClosePseudoConsole(HPCON(con)) };
        }
    }
}
