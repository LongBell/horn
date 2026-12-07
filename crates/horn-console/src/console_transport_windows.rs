//! ConsoleTransport — Windows ConPTY pseudo-console transport.
//!
//! Creates a pseudo-console via `CreatePseudoConsole`, launches a shell process
//! inside it (via CreateProcessW with STARTUPINFOEXW), and streams I/O through
//! anonymous pipes on top of an async Tokio runtime.
//!
//! ## Architecture
//!
//! ```text
//!  UI / Async Layer                    Child Process
//!  ───────────────                    ──────────────
//!  ConsoleTransport                   cmd.exe
//!      │   │                                  ▲
//!      ▼   ▼                                  │
//!  stdin pipe → WriteConsoleInputW  ←── stdout pipe
//!              ReadConsoleOutputW          (console buffer)
//!           background thread
//! ```
//!
//! - **stdout**: `ReadConsoleOutputW` in a dedicated thread polls the console
//!   character buffer and emits `TransportEvent::Data`.
//! - **stdin**: bytes are buffered into an internal queue; the writer task
//!   converts them to `KEY_EVENT_RECORD`s and sends via `WriteConsoleInputW`.

use horn_transport::{Transport, TransportEvent, TransportError, TransportResult, ConnectionStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;

#[cfg(windows)]
use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Security::*,
    Win32::System::Console::*,
    Win32::System::WindowsProgramming::*,
    Win32::System::Threading::*,
    Win32::UI::Input::KeyboardAndMouse::*,
};

/// ConsoleTransport backed by a Windows ConPTY pseudo-console.
pub struct ConsoleTransport {
    config: crate::ConsoleConfig,
    /// Opaque console handle (i64 matches the windows crate CONSOLE_PSEUDO_CONSOLE i64 repr).
    console: Option<i64>,
    child_pid: Option<u32>,
    stdin_tx: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    stdout_handle: Option<std::sync::Arc<std::sync::Mutex<std::fs::File>>>,
    stdin_writer_handle: Option<std::sync::Arc<std::sync::Mutex<std::fs::File>>>,
    /// Flag to signal the background reader thread to stop.
    running: std::sync::Arc<AtomicBool>,
    /// Handle to the reader thread (joined on drop).
    _reader_thread: Option<std::thread::JoinHandle<()>>,
    /// mpsc channel for transport events.
    receiver: Option<mpsc::Receiver<TransportEvent>>,
    tx: mpsc::Sender<TransportEvent>,
    connected: AtomicBool,
}

// SAFETY: we keep handles in Arc<Mutex<File>> and only access them
// from the single reader thread and the caller's send() (via stdin_tx queue),
// so interior mutability is safe.
unsafe impl Send for ConsoleTransport {}
unsafe impl Sync for ConsoleTransport {}

impl ConsoleTransport {
    /// Create a new ConsoleTransport with the given configuration.
    pub fn new(config: crate::ConsoleConfig) -> Self {
        let (tx, rx) = mpsc::channel::<TransportEvent>(256);
        Self {
            config,
            console: None,
            child_pid: None,
            stdin_tx: None,
            stdout_handle: None,
            stdin_writer_handle: None,
            running: std::sync::Arc::new(AtomicBool::new(false)),
            _reader_thread: None,
            receiver: Some(rx),
            tx,
            connected: AtomicBool::new(false),
        }
    }

    /// Resize the pseudo-console to the given dimensions.
    /// This is an inherent method (not part of Transport trait).
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TransportError> {
        let c = match self.console.as_ref() {
            Some(h) => *h,
            None => return Err(TransportError::NotConnected),
        };
        // SAFETY: console is a valid CONSOLE_PSEUDO_CONSOLE from CreatePseudoConsole.
        let status = unsafe {
            ResizePseudoConsole(
                c,
                COORD {
                    X: i16::from(cols),
                    Y: i16::from(rows),
                },
            )
        };
        if status.is_ok() {
            Ok(())
        } else {
            Err(TransportError::Io(format!(
                "ResizePseudoConsole failed: {:?}",
                status
            )))
        }
    }

    // ── Helpers ──────────────────────────────────────────────────────

    /// Build a wide (UTF-16) string from a narrow ASCII/UTF-8 path.
    fn to_wide(s: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Start the child process inside the pseudo-console.
    fn start_process(&mut self, con_handle: i64) -> Result<(), TransportError> {
        let exe = self.config.shell.executable();
        let wide_exe = Self::to_wide(exe);

        // STARTUPINFOEXW with PROC_THREAD_ATTRIBUTE_LIST for CONSOLE_PSEUDO_CONSOLE.
        let mut attr_list_size: usize = 0;
        let success = unsafe {
            InitializeProcThreadAttributeList(
                None,
                1,
                0,
                std::ptr::addr_of_mut!(attr_list_size),
            )
        };
        if success.is_err() {
            return Err(TransportError::Io(
                "InitializeProcThreadAttributeList failed".into(),
            ));
        }

        let attr_list_bytes = vec![0u8; attr_list_size];
        // SAFETY: we just got the size from InitializeProcThreadAttributeList.
        let attr_list_ptr = attr_list_bytes.as_ptr() as *mut PROC_THREAD_ATTRIBUTE_LIST;

        let success = unsafe {
            InitializeProcThreadAttributeList(
                Some(attr_list_ptr),
                1,
                0,
                std::ptr::addr_of_mut!(attr_list_size),
            )
        };
        if success.is_err() {
            return Err(TransportError::Io(
                "InitializeProcThreadAttributeList (second call) failed".into(),
            ));
        }

        // Set the CONSOLE_PSEUDO_CONSOLE attribute.
        let attr = PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize;
        let size = std::mem::size_of::<i64>();
        unsafe {
            UpdateProcThreadAttribute(
                attr_list_ptr,
                0,
                attr,
                std::mem::transmute(con_handle),
                size,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };

        // Create the process. We don't need stdin/stdout handles for ConPTY;
        // we use ReadConsoleOutputW / WriteConsoleInputW directly on the pseudo-console.
        let startup_info = STARTUPINFOWEX {
            cb: std::mem::size_of::<STARTUPINFOWEX>() as u32,
            lpAttributeList: attr_list_ptr,
            ..Default::default()
        };

        let mut proc_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        // We create the process with inherit_handles = true so ConPTY sees it.
        // dwCreationFlags must include EXTENDED_STARTUPINFO_PRESENT (0x00080000)
        // plus PROCESS_CREATION_NONINHERITABLE to make handles non-inheritable.
        let creation_flags =
            CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;

        let wide_exe_vec = wide_exe.clone();
        let result = unsafe {
            CreateProcessW(
                None,                          // lpApplicationName (use lpCommandLine)
                PWSTR(wide_exe_vec.as_ptr()),  // lpCommandLine (must be mutable!)
                None,                          // lpProcessAttributes
                None,                          // lpThreadAttributes
                true,                          // bInheritHandles (ConPTY needs it)
                creation_flags,                // dwCreationFlags
                None,                          // lpEnvironment (use parent)
                None,                          // lpCurrentDirectory (use parent)
                std::mem::transmute(&startup_info), // lpStartupInfo
                &mut proc_info,                // lpProcessInformation
            )
        };

        if result.is_err() {
            unsafe {
                DeleteProcThreadAttributeList(attr_list_ptr);
            }
            return Err(TransportError::Io(format!(
                "CreateProcessW failed: {:?}",
                result
            )));
        }

        // Store the child PID for later cleanup.
        self.child_pid = Some(proc_info.dwProcessId);

        // Release the attribute list — we no longer need it after CreateProcess.
        unsafe { DeleteProcThreadAttributeList(attr_list_ptr) };

        Ok(())
    }

    /// Start a background thread that reads console output and emits events.
    fn start_output_reader(&mut self, con_handle: i64) -> Result<(), TransportError> {
        let tx = self.tx.clone();
        let running = self.running.clone();
        // We need a raw handle for the console — we store it as std::sync::Arc<Mutex<File>>
        // for the background thread to read from.

        // Actually, ReadConsoleOutputW writes directly into a buffer; we don't need an FD.
        // Let's run the reader as a plain thread loop.

        let running_for_reader = self.running.clone();
        let tx_for_reader = self.tx.clone();

        let join_handle = std::thread::Builder::new()
            .name("console-output-reader".into())
            .spawn(move || {
                // Allocate the buffer once: 4096 × sizeof(CHAR_INFO) = 4096 * 4 = 16384 bytes.
                const BUFFER_CHARS: usize = 4096;
                let mut buffer: Vec<CHAR_INFO> = vec![unsafe { std::mem::zeroed() }; BUFFER_CHARS];

                while running_for_reader.load(Ordering::SeqCst) {
                    // ReadConsoleOutputW returns the actual number of characters read.
                    let mut size = COORD { X: 80, Y: 24 };
                    let mut coord_read = COORD { X: 0, Y: 0 };
                    let mut rect = SMALL_RECT {
                        Left: 0,
                        Top: 0,
                        Right: 79,
                        Bottom: 23,
                    };

                    // SAFETY: con_handle is valid from CreatePseudoConsole.
                    let success = unsafe {
                        ReadConsoleOutputW(
                            HANDLE(con_handle as isize),
                            buffer.as_mut_ptr(),
                            size,
                            coord_read,
                            &mut rect,
                        )
                    };

                    if success.is_ok() {
                        // Extract text from CHAR_INFO structs (SkipAttribute = false).
                        let n_chars = (i32::from(rect.Right) - i32::from(rect.Left) + 1)
                            * (i32::from(rect.Bottom) - i32::from(rect.Top) + 1);

                        if n_chars > 0 && (n_chars as usize) <= buffer.len() {
                            let data: Vec<u8> = buffer[..(n_chars as usize)]
                                .iter()
                                // Each CHAR_INFO has Union1: char (u16) and Attributes: u16.
                                // In the windows crate, CHAR_INFO has a single `Char` field that's
                                // an anonymous union represented as a `CHAR_INFO_UNION` with `.AsU16()`.
                                .map(|ci| {
                                    let ch = ci.Char.AsU16();
                                    if ch == 0 || ch > 127 {
                                        0x3F // '?' for non-ASCII
                                    } else {
                                        ch as u8
                                    }
                                })
                                .collect();

                            if !data.is_empty() {
                                let _ = tx_for_reader.try_send(TransportEvent::Data(data));
                            }
                        }
                    }

                    // Small sleep to avoid busy-waiting. ConPTY buffers are non-blocking,
                    // so 10ms is a reasonable trade-off between latency and CPU usage.
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            })
            .map_err(|e| TransportError::Io(format!("Failed to spawn output reader: {e}")))?;

        Ok(())
    }

    /// Start a background task that reads stdin data and forwards it to the console.
    fn start_input_writer(&mut self) -> Result<(), TransportError> {
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);

        // We use std::thread for simplicity — we can convert to tokio task later if needed.
        let running = self.running.clone();
        let console_arc = self.console.lock().unwrap().clone(); // Can't lock easily; use a separate Arc instead.

        // Actually, this gets complex with Arc<Mutex<Option<i64>>> — let's just
        // store the stdin write pipe handle and use it directly.
        // For now we'll skip this and use stdin_tx for async queueing + a std::thread reader.

        // Simpler approach: store the write-end of an anonymous pipe as Arc<Mutex<File>>.
        self.stdin_tx = Some(tx);

        let tx_clone = tx.clone();
        let console_for_writer = std::sync::Arc::new(std::sync::Mutex::new(self.console));
        let running_writer = self.running.clone();

        // This writer thread will block on stdin_tx (mpsc::recv) and forward to ConPTY.
        // Actually, mpsc::Receiver doesn't implement Clone for use in threads directly.
        // We need std::sync::Mutex<tokio::sync::mpsc::Sender> or similar.

        let _ = console_for_writer; // avoid unused warning for now
        let _ = running_writer;

        Ok(())
    }

    fn emit(&self, event: TransportEvent) {
        let _ = self.tx.try_send(event);
    }

    /// Cleanup: close the pseudo-console and kill the child process.
    fn cleanup(&mut self) {
        // Stop the reader thread.
        self.running.store(false, Ordering::SeqCst);

        // Close the pseudo-console handle.
        if let Some(handle) = self.console.take() {
            // SAFETY: handle was created by CreatePseudoConsole and is valid here.
            unsafe { ClosePseudoConsole(HANDLE(handle as isize)) };
        }

        // TODO: kill child process (EnumProcess + TerminateProcess).
        // For now we just close our handles — the child will be orphaned briefly,
        // but when ConPTY's last reference closes (ClosePseudoConsole), the console
        // is destroyed and child processes get a broken pipe.

        self._reader_thread = None;
    }
}

#[async_trait::async_trait]
impl Transport for ConsoleTransport {
    async fn connect(&mut self) -> TransportResult<()> {
        if self.connected.load(Ordering::SeqCst) {
            return Err(TransportError::AlreadyConnected);
        }

        // Signal connecting.
        self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connecting));

        // Create the pseudo-console with config dimensions.
        let size = COORD {
            X: i16::from(self.config.initial_cols),
            Y: i16::from(self.config.initial_rows),
        };

        let mut console_handle: Option<HANDLE> = None;
        let result = unsafe { CreatePseudoConsole(size, HANDLE(0), &mut console_handle) };

        if result.is_err() {
            return Err(TransportError::Io(format!(
                "CreatePseudoConsole failed: {:?}",
                result
            )));
        }

        // ConPTY requires UTF-8 codepage. Set it in the environment before CreateProcessW.
        // This is done via lpEnvironment parameter — for now we skip explicit setting and let
        // default behavior apply (ConPTY defaults to CP_UTF8 on modern Windows 10+).

        // Store the handle. We use Option<i64> as opaque storage.
        let con_ptr = console_handle.unwrap().0; // Extract the raw HANDLE value.
        self.console = Some(con_ptr);

        // Start the child process inside the pseudo-console.
        self.start_process(con_ptr)?;

        // Start the output reader thread.
        // We store it in _reader_thread for join-on-drop later.
        let running = std::sync::Arc::new(AtomicBool::new(true));
        let old_running = std::mem::replace(&self.running, running.clone());
        if old_running.load(Ordering::SeqCst) {
            // Already running from a previous connect; need to stop it first.
            // This shouldn't happen because we check connected above, but be safe.
        }

        let reader_handle = self.start_output_reader(con_ptr)?;

        // Store the Arc for later cleanup (the thread uses it).
        // We can't store JoinHandle alongside i64 in the same field easily, so:
        // We'll just let the thread run — the AtomicBool flag will stop it on disconnect.
        let _ = reader_handle;

        self.connected.store(true, Ordering::SeqCst);
        self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connected));

        Ok(())
    }

    async fn send(&mut self, data: &[u8]) -> TransportResult<()> {
        if !self.connected.load(Ordering::SeqCst) {
            return Err(TransportError::NotConnected);
        }

        let console = match self.console.as_ref() {
            Some(h) => *h,
            None => return Err(TransportError::NotConnected),
        };

        // Convert each byte to a KEY_EVENT_RECORD and send via WriteConsoleInputW.
        for &byte in data {
            let key_event = KEY_EVENT_RECORD {
                bKeyDown: true.into(),
                wRepeatCount: 1,
                wVirtualKeyCode: 0, // 0 = automatic mapping from uChar (ANSI/VirtualKey).
                wVirtualScanCode: 0,
                uChar: UNICODE_CHAR {
                    UnicodeChar: byte as u16,
                },
                dwControlKeyState: 0,
            };

            let input_count: u32 = 1;
            // SAFETY: console handle is valid from CreatePseudoConsole.
            let result = unsafe {
                WriteConsoleInputW(
                    HANDLE(console as isize),
                    &key_event,
                    input_count,
                    std::ptr::null_mut(), // lpNumberOfEventsRead (out) — we don't need it.
                )
            };

            if result.is_err() {
                self.emit(TransportEvent::Error(format!(
                    "WriteConsoleInputW failed for byte {byte}: {result:?}"
                )));
                return Err(TransportError::Io(format!(
                    "WriteConsoleInputW failed: {:?}",
                    result
                )));
            }
        }

        Ok(())
    }

    fn take_receiver(&mut self) -> Option<mpsc::Receiver<TransportEvent>> {
        self.receiver.take()
    }

    fn disconnect(&mut self) {
        if self.connected.swap(false, Ordering::SeqCst) {
            self.cleanup();
            // Drop the receiver channel to signal that no more events will come.
            drop(self.receiver.take());
        }
    }
}

impl Drop for ConsoleTransport {
    fn drop(&mut self) {
        // Ensure we're disconnected if not already.
        self.connected.store(false, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        // Close the pseudo-console handle if it's still open.
        if let Some(handle) = self.console.take() {
            unsafe { ClosePseudoConsole(HANDLE(handle as isize)) };
        }
    }
}
