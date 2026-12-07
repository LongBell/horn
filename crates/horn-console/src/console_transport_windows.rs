//! ConsoleTransport — Windows ConPTY pseudo-console transport.
//!
//! Architecture (per the real Win32 ConPTY contract):
//! 1. Create two anonymous pipes with `CreatePipe`:
//!    - "input" pipe: our write end feeds the pseudo console's stdin.
//!    - "output" pipe: our read end drains the pseudo console's stdout.
//! 2. `CreatePseudoConsole(size, input_read, output_write, 0)` creates the HPCON and
//!    internally duplicates the handles we hand it, so we close our copies of
//!    `input_read` / `output_write` right after the call.
//! 3. Launch the child shell with `CreateProcessW`, passing a `STARTUPINFOEXW` whose
//!    attribute list carries `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` bound to the HPCON.
//! 4. Byte I/O against the pseudo console is just `ReadFile`/`WriteFile` on the pipe
//!    handles we kept (`output_read` for incoming data, `input_write` for outgoing) —
//!    there is no console-buffer API involved once the pty is wired up.
//! 5. `ResizePseudoConsole` / `ClosePseudoConsole` complete the lifecycle.

use horn_transport::{ConnectionStatus, Transport, TransportEvent, TransportError};
use tokio::sync::mpsc;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
    TerminateProcess, UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTUPINFOEXW,
    STARTUPINFOW,
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
};

/// Map a windows-rs `windows_core::Error`/other display-able error into our own
/// transport-wide error type. Kept as a free function (not a `From` impl) because
/// `windows::core::Error` lives in a dependency we don't own.
fn io_err(context: &str, e: impl std::fmt::Display) -> TransportError {
    TransportError::Io(format!("{context}: {e}"))
}

/// ConsoleTransport backed by a Windows ConPTY pseudo-console.
pub struct ConsoleTransport {
    config: crate::ConsoleConfig,
    /// The pseudo-console handle (HPCON).
    console: Option<HPCON>,
    /// Our end of the pipe we write child-stdin bytes into.
    input_write: Option<HANDLE>,
    /// Our end of the pipe we read child-stdout bytes from.
    output_read: Option<HANDLE>,
    child_process: Option<HANDLE>,
    child_thread: Option<HANDLE>,
    child_pid: Option<u32>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _reader_thread: Option<std::thread::JoinHandle<()>>,
    receiver: Option<mpsc::Receiver<TransportEvent>>,
    tx: mpsc::Sender<TransportEvent>,
    connected: std::sync::atomic::AtomicBool,
}

// SAFETY: all Windows HANDLE/HPCON values here are process-global kernel handles;
// moving them across threads is sound as long as we don't call ConPTY's non-thread-safe
// setup functions concurrently, which our connect()/disconnect() guard against via
// the `connected` flag.
unsafe impl Send for ConsoleTransport {}
unsafe impl Sync for ConsoleTransport {}

impl ConsoleTransport {
    /// Create a new ConsoleTransport with the given config.
    pub fn new(config: crate::ConsoleConfig) -> Self {
        let (tx, rx) = mpsc::channel::<TransportEvent>(256);
        Self {
            config,
            console: None,
            input_write: None,
            output_read: None,
            child_process: None,
            child_thread: None,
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
            ResizePseudoConsole(con, COORD { X: cols as i16, Y: rows as i16 })
                .map_err(|e| io_err("ResizePseudoConsole failed", e))?;
        }
        Ok(())
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Start the child shell process inside the pseudo-console.
    fn start_process(&mut self, con: HPCON) -> Result<(), TransportError> {
        let mut cmd_wide = Self::to_wide(self.config.shell.executable());

        // First call to get required PROC_THREAD_ATTRIBUTE_LIST size.
        let mut attr_size: usize = 0;
        unsafe {
            // Expected to fail with ERROR_INSUFFICIENT_BUFFER; we only want attr_size.
            let _ = InitializeProcThreadAttributeList(
                LPPROC_THREAD_ATTRIBUTE_LIST::default(),
                1,
                0,
                &mut attr_size,
            );
        }
        if attr_size == 0 {
            return Err(TransportError::Io(
                "InitializeProcThreadAttributeList(size probe) returned 0".into(),
            ));
        }

        let mut attr_bytes: Vec<u8> = vec![0u8; attr_size];
        let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_bytes.as_mut_ptr() as *mut _);

        // Second call to actually initialize the list.
        unsafe {
            InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
                .map_err(|e| io_err("InitializeProcThreadAttributeList failed", e))?;
        }

        // Set the PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE attribute to our HPCON.
        let con_box = con; // HPCON is Copy; take its address for UpdateProcThreadAttribute.
        let result = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(&con_box as *const HPCON as *const core::ffi::c_void),
                std::mem::size_of::<HPCON>(),
                None,
                None,
            )
        };
        if let Err(e) = result {
            unsafe { DeleteProcThreadAttributeList(attr_list) };
            return Err(io_err("UpdateProcThreadAttribute failed", e));
        }

        let startup_info_ex = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                ..Default::default()
            },
            lpAttributeList: attr_list,
        };

        let mut proc_info = PROCESS_INFORMATION::default();
        let creation_flags =
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_CONSOLE;

        let create_result = unsafe {
            CreateProcessW(
                windows::core::PCWSTR::null(),
                windows::core::PWSTR(cmd_wide.as_mut_ptr()),
                None,
                None,
                false,
                creation_flags,
                None,
                windows::core::PCWSTR::null(),
                &startup_info_ex.StartupInfo as *const STARTUPINFOW,
                &mut proc_info,
            )
        };

        unsafe { DeleteProcThreadAttributeList(attr_list) };

        if let Err(e) = create_result {
            return Err(io_err("CreateProcessW failed", e));
        }

        self.child_pid = Some(proc_info.dwProcessId);
        self.child_process = Some(proc_info.hProcess);
        self.child_thread = Some(proc_info.hThread);

        // Start the background output reader thread.
        if let Some(output_read) = self.output_read {
            let join_handle = self.spawn_output_reader(output_read)?;
            self._reader_thread = Some(join_handle);
        }

        Ok(())
    }

    /// Spawn a background thread that blocks on ReadFile against the ConPTY output pipe.
    fn spawn_output_reader(
        &self,
        output_read: HANDLE,
    ) -> Result<std::thread::JoinHandle<()>, TransportError> {
        let tx = self.tx.clone();
        let running = self.running.clone();
        // SAFETY: HANDLE is a plain kernel handle (isize-sized); transferring ownership
        // of the raw value into the thread closure is sound, the thread exclusively
        // owns it for the duration of the read loop.
        struct SendHandle(HANDLE);
        unsafe impl Send for SendHandle {}
        let handle = SendHandle(output_read);

        let join_handle = std::thread::Builder::new()
            .name("console-output-reader".into())
            .spawn(move || {
                let handle = handle;
                let mut buf = [0u8; 4096];
                running.store(true, std::sync::atomic::Ordering::SeqCst);

                while running.load(std::sync::atomic::Ordering::SeqCst) {
                    let mut bytes_read: u32 = 0;
                    // SAFETY: handle.0 is a valid, open pipe HANDLE for the lifetime
                    // of this loop (closed only after `running` is cleared).
                    let ok = unsafe {
                        ReadFile(handle.0, Some(&mut buf), Some(&mut bytes_read), None)
                    };
                    match ok {
                        Ok(()) if bytes_read > 0 => {
                            let data = buf[..bytes_read as usize].to_vec();
                            let _ = tx.try_send(TransportEvent::Data(data));
                        }
                        Ok(()) => {
                            // Zero-byte read: pipe still open but nothing pending yet.
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => {
                            // Pipe broken (child exited / pty closed) — stop reading.
                            break;
                        }
                    }
                }
            })
            .map_err(|e| TransportError::Io(format!("Failed to spawn output reader thread: {e}")))?;

        Ok(join_handle)
    }

    /// Write raw bytes to the pseudo console's stdin pipe.
    fn write_input(&self, data: &[u8]) -> Result<(), TransportError> {
        let handle = self.input_write.ok_or(TransportError::NotConnected)?;
        let mut bytes_written: u32 = 0;
        // SAFETY: handle is a valid, open pipe HANDLE owned by this ConsoleTransport.
        unsafe {
            WriteFile(handle, Some(data), Some(&mut bytes_written), None)
                .map_err(|e| io_err("WriteFile failed", e))?;
        }
        Ok(())
    }

    fn emit(&self, event: TransportEvent) {
        let _ = self.tx.try_send(event);
    }

    fn cleanup(&mut self) {
        self.running.store(false, std::sync::atomic::Ordering::SeqCst);

        if let Some(proc) = self.child_process.take() {
            // SAFETY: proc is a valid HANDLE from CreateProcessW; best-effort terminate.
            unsafe {
                let _ = TerminateProcess(proc, 0);
                let _ = CloseHandle(proc);
            }
        }
        if let Some(thread) = self.child_thread.take() {
            unsafe { let _ = CloseHandle(thread); }
        }
        if let Some(con) = self.console.take() {
            // SAFETY: con is a valid HPCON from CreatePseudoConsole.
            unsafe { ClosePseudoConsole(con) };
        }
        if let Some(h) = self.input_write.take() {
            unsafe { let _ = CloseHandle(h); }
        }
        if let Some(h) = self.output_read.take() {
            unsafe { let _ = CloseHandle(h); }
        }
    }
}

#[async_trait::async_trait]
impl Transport for ConsoleTransport {
    async fn connect(&mut self) -> Result<(), TransportError> {
        if self.connected.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::AlreadyConnected);
        }

        self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connecting));

        let size = COORD {
            X: self.config.initial_cols as i16,
            Y: self.config.initial_rows as i16,
        };

        // Pipe #1: our write end feeds the pty's stdin; conpty reads from `in_read`.
        let mut in_read = HANDLE::default();
        let mut in_write = HANDLE::default();
        // Pipe #2: conpty writes to `out_write`; our read end drains it as stdout.
        let mut out_read = HANDLE::default();
        let mut out_write = HANDLE::default();

        unsafe {
            CreatePipe(&mut in_read, &mut in_write, None, 0)
                .map_err(|e| io_err("CreatePipe(stdin) failed", e))?;
            if let Err(e) = CreatePipe(&mut out_read, &mut out_write, None, 0) {
                let _ = CloseHandle(in_read);
                let _ = CloseHandle(in_write);
                return Err(io_err("CreatePipe(stdout) failed", e));
            }
        }

        let hpc_result = unsafe { CreatePseudoConsole(size, in_read, out_write, 0) };

        // The pseudo console duplicates these handles internally; our copies of the
        // "far" ends are no longer needed regardless of success or failure.
        unsafe {
            let _ = CloseHandle(in_read);
            let _ = CloseHandle(out_write);
        }

        let con = match hpc_result {
            Ok(hpc) => hpc,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(in_write);
                    let _ = CloseHandle(out_read);
                }
                return Err(io_err("CreatePseudoConsole failed", e));
            }
        };

        self.console = Some(con);
        self.input_write = Some(in_write);
        self.output_read = Some(out_read);

        match self.start_process(con) {
            Ok(()) => {
                self.connected.store(true, std::sync::atomic::Ordering::SeqCst);
                self.emit(TransportEvent::StatusChanged(ConnectionStatus::Connected));
                Ok(())
            }
            Err(e) => {
                self.cleanup();
                Err(e)
            }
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
            drop(self.receiver.take());
        }
    }
}

impl Drop for ConsoleTransport {
    fn drop(&mut self) {
        self.connected.store(false, std::sync::atomic::Ordering::SeqCst);
        self.cleanup();
    }
}
