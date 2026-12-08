//! Horn — cross-platform terminal client. egui/eframe 0.33 UI entry point.

use eframe::egui;
use horn_terminal::{AnsiParser, Color as TColor};
use horn_transport::{
    ConnectionStatus, ConsoleConfig, ConsoleTransport, HostKeyResponder, SshAuth, SshTransport,
    SerialConfig, SerialTransport, Transport, TransportEvent,
};
use horn_core::{ConnectionKind, SecureStoreError, SessionProfile, unprotect_secret};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;

mod macro_panel;
mod session_panel;

use macro_panel::MacroPanelState;
use session_panel::SessionPanelState;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Horn")
            .with_inner_size([960.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Horn",
        options,
        Box::new(|cc| Ok(Box::new(HornApp::new(cc)))),
    )
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Terminal,
    Sessions,
    Macros,
}

/// A pending SSH TOFU host-key decision awaiting a human response from the UI.
struct PendingHostKeyPrompt {
    host: String,
    port: u16,
    fingerprint: String,
    /// `None` means the key was already auto-trusted (informational only);
    /// `Some` means the UI must call `.respond(true/false)` on it.
    responder: Option<HostKeyResponder>,
}

/// Bridges tokio-async Transport events into the egui UI thread.
struct TerminalState {
    parser: Arc<Mutex<AnsiParser>>,
    transport: Option<Box<dyn Transport>>,
    status: Arc<Mutex<ConnectionStatus>>,
    repaint_rx: std_mpsc::Receiver<()>,
    rt: tokio::runtime::Runtime,
    /// Pending interactive SSH host-key prompt, if any (set by the pump task).
    host_key_prompt: Arc<Mutex<Option<PendingHostKeyPrompt>>>,
    /// Last informational/error message surfaced from a Transport (shown as a toast).
    last_message: Arc<Mutex<Option<String>>>,
}

impl TerminalState {
    fn new() -> Self {
        let parser = Arc::new(Mutex::new(AnsiParser::new(24, 80)));
        let (repaint_tx, repaint_rx) = std_mpsc::channel::<()>();
        let host_key_prompt = Arc::new(Mutex::new(None));
        let last_message = Arc::new(Mutex::new(None));

        // Spawn the background transport pump before boxing.
        let mut transport = ConsoleTransport::new(ConsoleConfig::default());
        Self::spawn_pump(
            parser.clone(),
            transport.take_receiver(),
            repaint_tx,
            host_key_prompt.clone(),
            last_message.clone(),
        );

        let status = Arc::new(Mutex::new(ConnectionStatus::Disconnected));

        let rt = tokio::runtime::Runtime::new().expect("failed to start tokio runtime");

        Self {
            parser,
            transport: Some(Box::new(transport)),
            status,
            repaint_rx,
            rt,
            host_key_prompt,
            last_message,
        }
    }

    /// Spawn the background task that pumps TransportEvents into the parser.
    fn spawn_pump(
        parser: Arc<Mutex<AnsiParser>>,
        receiver: Option<tokio::sync::mpsc::Receiver<TransportEvent>>,
        repaint_tx: std_mpsc::Sender<()>,
        host_key_prompt: Arc<Mutex<Option<PendingHostKeyPrompt>>>,
        last_message: Arc<Mutex<Option<String>>>,
    ) {
        if let Some(mut receiver) = receiver {
            tokio::spawn(async move {
                while let Some(event) = receiver.recv().await {
                    match event {
                        TransportEvent::Data(bytes) => {
                            parser.lock().feed(&bytes);
                        }
                        TransportEvent::Error(msg) => {
                            *last_message.lock() = Some(msg);
                        }
                        TransportEvent::StatusChanged(_) => {}
                        TransportEvent::HostKeyUnknown { host, port, fingerprint, respond } => {
                            match respond {
                                Some(responder) => {
                                    *host_key_prompt.lock() = Some(PendingHostKeyPrompt {
                                        host,
                                        port,
                                        fingerprint,
                                        responder: Some(responder),
                                    });
                                }
                                None => {
                                    *last_message.lock() = Some(format!(
                                        "已自動信任 {host}:{port} 的主機金鑰 (TOFU, fingerprint {fingerprint})"
                                    ));
                                }
                            }
                        }
                    }
                    let _ = repaint_tx.send(());
                }
            });
        }
    }

    fn disconnect(&mut self) {
        if let Some(t) = self.transport.as_mut() {
            t.disconnect();
        }
        *self.status.lock() = ConnectionStatus::Disconnected;
    }

    fn send_bytes(&mut self, bytes: Vec<u8>) {
        if *self.status.lock() != ConnectionStatus::Connected {
            return;
        }
        if let Some(t) = self.transport.as_mut() {
            let _ = self.rt.block_on(t.send(&bytes));
        }
    }

    /// Send a sequence of (bytes, delay_ms) with sleeps between them.
    fn send_payload(&mut self, payload: Vec<(Vec<u8>, u64)>) {
        if *self.status.lock() != ConnectionStatus::Connected {
            return;
        }
        let Some(transport) = self.transport.as_mut() else {
            return;
        };
        self.rt.block_on(async {
            for (idx, (bytes, delay_ms)) in payload.iter().enumerate() {
                if idx > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
                }
                let _ = transport.send(bytes).await;
            }
        });
    }

    /// Replace the current transport with a new one derived from `profile`,
    /// re-register the background pump, and connect.
    fn rebind_and_connect(&mut self, profile: &SessionProfile) {
        let prev = self.transport.take();
        drop(prev); // drop old transport (disconnect + close channel)

        *self.status.lock() = ConnectionStatus::Connecting;

        let mut new_transport: Box<dyn Transport> = match profile.kind {
            ConnectionKind::Console => {
                let cfg = ConsoleConfig::default();
                Box::new(ConsoleTransport::new(cfg))
            }
            ConnectionKind::Ssh => {
                let host = profile.host.as_deref().unwrap_or("localhost");
                let port = profile.port.unwrap_or(22);
                let addr = format!("{host}:{port}");
                let username = profile.username.as_deref().unwrap_or("root").to_string();
                let password = match &profile.encrypted_password {
                    Some(enc) => match unprotect_secret(enc) {
                        Ok(pwd) => pwd,
                        Err(SecureStoreError::DecryptionError(msg)) => {
                            eprintln!("horn-app: decrypt failed: {msg}");
                            String::new()
                        }
                        Err(e) => {
                            eprintln!("horn-app: unprotect_secret error: {e}");
                            String::new()
                        }
                    },
                    None => String::new(),
                };
                let auth = SshAuth::Password { password };
                Box::new(SshTransport::new(addr, username, auth))
            }
            ConnectionKind::Serial => {
                let port_name = profile.com_port.as_deref().unwrap_or("COM1").to_string();
                let baud_rate = profile.baud_rate.unwrap_or(115_200);
                let cfg = SerialConfig {
                    port_name,
                    baud_rate,
                    ..Default::default()
                };
                Box::new(SerialTransport::new(cfg))
            }
        };

        // Spawn the new transport's pump task.
        Self::spawn_pump(
            self.parser.clone(),
            new_transport.take_receiver(),
            self.repaint_tx_fresh(),
            self.host_key_prompt.clone(),
            self.last_message.clone(),
        );
        self.transport = Some(new_transport);

        // Now connect the new transport.
        if let Some(t) = self.transport.as_mut() {
            match self.rt.block_on(t.connect()) {
                Ok(()) => *self.status.lock() = ConnectionStatus::Connected,
                Err(e) => eprintln!("horn-app: connect failed: {e}"),
            }
        }
    }

    /// Create a fresh repaint channel pair; keeps the receiver on self.
    fn repaint_tx_fresh(&mut self) -> std_mpsc::Sender<()> {
        let (tx, rx) = std_mpsc::channel::<()>();
        self.repaint_rx = rx;
        tx
    }

    fn drain_repaint_pings(&self) -> bool {
        let mut any = false;
        while self.repaint_rx.try_recv().is_ok() {
            any = true;
        }
        any
    }
}

struct HornApp {
    tab: Tab,
    terminal: TerminalState,
    sessions: SessionPanelState,
    macros: MacroPanelState,
}

impl HornApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self {
            tab: Tab::Terminal,
            terminal: TerminalState::new(),
            sessions: SessionPanelState::new(),
            macros: MacroPanelState::new(),
        }
    }

    fn to_color32(c: TColor) -> egui::Color32 {
        match c {
            TColor::Default => egui::Color32::from_rgb(220, 220, 220),
            TColor::Indexed(_) | TColor::Rgb(_, _, _) => {
                let (r, g, b) = c.to_rgb24().unwrap_or((220, 220, 220));
                egui::Color32::from_rgb(r, g, b)
            }
            TColor::Black => egui::Color32::BLACK,
            TColor::Red => egui::Color32::from_rgb(205, 49, 49),
            TColor::Green => egui::Color32::from_rgb(13, 188, 121),
            TColor::Yellow => egui::Color32::from_rgb(229, 229, 16),
            TColor::Blue => egui::Color32::from_rgb(36, 114, 200),
            TColor::Magenta => egui::Color32::from_rgb(188, 63, 188),
            TColor::Cyan => egui::Color32::from_rgb(17, 168, 205),
            TColor::White => egui::Color32::from_rgb(229, 229, 229),
            TColor::BrightBlack => egui::Color32::from_rgb(102, 102, 102),
            TColor::BrightRed => egui::Color32::from_rgb(241, 76, 76),
            TColor::BrightGreen => egui::Color32::from_rgb(35, 209, 139),
            TColor::BrightYellow => egui::Color32::from_rgb(245, 245, 67),
            TColor::BrightBlue => egui::Color32::from_rgb(59, 142, 234),
            TColor::BrightMagenta => egui::Color32::from_rgb(214, 112, 214),
            TColor::BrightCyan => egui::Color32::from_rgb(41, 184, 219),
            TColor::BrightWhite => egui::Color32::WHITE,
        }
    }

    /// Lighten a colour slightly to emulate "bold = increased intensity".
    fn brighten(c: egui::Color32) -> egui::Color32 {
        let boost = |v: u8| -> u8 { (v as u16 + 40).min(255) as u8 };
        egui::Color32::from_rgb(boost(c.r()), boost(c.g()), boost(c.b()))
    }

    /// Map a non-text egui key event (with modifiers) to the bytes to send.
    fn key_to_bytes(key: egui::Key, modifiers: &egui::Modifiers) -> Option<Vec<u8>> {
        if modifiers.ctrl {
            let name = key.name();
            if name.len() == 1 {
                let upper = name.chars().next().unwrap().to_ascii_uppercase();
                if upper.is_ascii_alphabetic() {
                    let code = (upper as u8) - b'A' + 1;
                    return Some(vec![code]);
                }
            }
        }
        Some(match key {
            egui::Key::Enter => vec![0x0D],
            egui::Key::Backspace => vec![0x7F],
            egui::Key::Tab => vec![0x09],
            egui::Key::Escape => vec![0x1B],
            egui::Key::ArrowUp => vec![0x1B, b'[', b'A'],
            egui::Key::ArrowDown => vec![0x1B, b'[', b'B'],
            egui::Key::ArrowRight => vec![0x1B, b'[', b'C'],
            egui::Key::ArrowLeft => vec![0x1B, b'[', b'D'],
            egui::Key::Delete => vec![0x1B, b'[', b'3', b'~'],
            egui::Key::Insert => vec![0x1B, b'[', b'2', b'~'],
            _ => return None,
        })
    }

    fn render_connection_bar(&mut self, ui: &mut egui::Ui) {
        let status = *self.terminal.status.lock();
        let selected_label = self.sessions.selected_id.as_deref().unwrap_or("(none)");

        ui.horizontal(|ui| {
            let label = match status {
                ConnectionStatus::Disconnected => "Disconnected",
                ConnectionStatus::Connecting => "Connecting...",
                ConnectionStatus::Connected => "Connected",
            };
            ui.label(format!("Status: {label}"));
            ui.separator();
            ui.label(format!("Profile: {selected_label}"));

            if status == ConnectionStatus::Connected {
                if ui.button("Disconnect").clicked() {
                    self.terminal.disconnect();
                }
            } else {
                // Show "Connect" button when there's a session selected.
                let can_connect = self.sessions.selected_id.is_some();
                if ui.add_enabled(can_connect, egui::Button::new("Connect")).clicked() && can_connect {
                    if let Some(ref sid) = self.sessions.selected_id {
                        if let Some(profile) = self.sessions.store.find(sid) {
                            self.terminal.rebind_and_connect(profile);
                            // Switch to Terminal tab after connect.
                            self.tab = Tab::Terminal;
                        }
                    }
                }
            }

            if let Some(msg) = self.terminal.last_message.lock().as_deref() {
                ui.separator();
                ui.label(msg);
            }
        });
    }

    /// Modal dialog for an interactive SSH TOFU host-key decision. Blocks
    /// interaction with the rest of the UI until the user accepts or
    /// rejects the unknown host key.
    fn render_host_key_dialog(&mut self, ctx: &egui::Context) {
        let prompt_info = {
            let guard = self.terminal.host_key_prompt.lock();
            guard
                .as_ref()
                .map(|p| (p.host.clone(), p.port, p.fingerprint.clone()))
        };
        let Some((host, port, fingerprint)) = prompt_info else {
            return;
        };

        let mut decision: Option<bool> = None;
        egui::Window::new("未知的主機金鑰 / Unknown Host Key")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!("主機 / Host: {host}:{port}"));
                ui.label("此主機尚未被信任，第一次連線 (TOFU)。");
                ui.label("This host has not been trusted before (Trust On First Use).");
                ui.separator();
                ui.label("Fingerprint:");
                ui.monospace(&fingerprint);
                ui.separator();
                ui.label("請核對此 fingerprint 是否與伺服器管理員提供的一致。");
                ui.horizontal(|ui| {
                    if ui.button("信任並連線 / Trust & Connect").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("拒絕 / Reject").clicked() {
                        decision = Some(false);
                    }
                });
            });

        if let Some(accept) = decision {
            if let Some(mut pending) = self.terminal.host_key_prompt.lock().take() {
                if let Some(responder) = pending.responder.take() {
                    responder.respond(accept);
                }
            }
        }
    }

    fn handle_keyboard_input(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(bytes) = Self::key_to_bytes(key, &modifiers) {
                        self.terminal.send_bytes(bytes);
                    }
                }
                egui::Event::Text(text) => {
                    if !text.is_empty() && !text.chars().all(|c| c.is_control()) {
                        self.terminal.send_bytes(text.into_bytes());
                    }
                }
                _ => {}
            }
        }
    }

    /// Draw the terminal grid cell-by-cell with the egui painter (no ctx.canvas() in 0.33).
    fn render_terminal(&self, ui: &mut egui::Ui) {
        let font_id = egui::FontId::monospace(14.0);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&font_id, 'M'));
        let row_h = ui.ctx().fonts_mut(|f| f.row_height(&font_id));

        let (rect, _resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), ui.available_height()),
            egui::Sense::click(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 18, 18));

        let parser = self.terminal.parser.lock();
        let screen = parser.screen();
        let (cursor_row, cursor_col) = (screen.cursor_row(), screen.cursor_col());

        for (row_idx, row_cells) in screen.grid_iter().enumerate() {
            let y = rect.top() + row_idx as f32 * row_h;
            if y > rect.bottom() {
                break;
            }
            for (col_idx, cell) in row_cells.iter().enumerate() {
                let x = rect.left() + col_idx as f32 * char_w;
                if x > rect.right() {
                    break;
                }
                let cell_rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(char_w, row_h));
                // Reverse video swaps fg/bg for this cell.
                let (mut fg, mut bg) = (cell.fg, cell.bg);
                if cell.reverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if bg != TColor::Default {
                    painter.rect_filled(cell_rect, 0.0, Self::to_color32(bg));
                }
                if cell.ch != ' ' {
                    let mut fg_color = Self::to_color32(fg);
                    if cell.bold {
                        fg_color = Self::brighten(fg_color);
                    }
                    painter.text(
                        egui::pos2(x, y),
                        egui::Align2::LEFT_TOP,
                        cell.ch,
                        font_id.clone(),
                        fg_color,
                    );
                }
                if cell.underline {
                    painter.line_segment(
                        [egui::pos2(x, y + row_h - 2.0), egui::pos2(x + char_w, y + row_h - 2.0)],
                        egui::Stroke::new(1.0_f32, Self::to_color32(fg)),
                    );
                }
                if row_idx == cursor_row && col_idx == cursor_col {
                    painter.line_segment(
                        [egui::pos2(x, y + row_h - 1.0), egui::pos2(x + char_w, y + row_h - 1.0)],
                        egui::Stroke::new(1.5_f32, egui::Color32::LIGHT_GRAY),
                    );
                }
            }
        }
    }
}

impl eframe::App for HornApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Terminal, "Terminal");
                ui.selectable_value(&mut self.tab, Tab::Sessions, "Sessions");
                ui.selectable_value(&mut self.tab, Tab::Macros, "Macros");
                ui.separator();
                self.render_connection_bar(ui);
            });
        });

        // Process keyboard input (must come before rendering so keys don't affect UI widgets).
        if self.tab == Tab::Terminal {
            self.handle_keyboard_input(ctx);
        }

        // Interactive SSH TOFU prompt takes priority over tab content.
        self.render_host_key_dialog(ctx);

        match self.tab {
            Tab::Terminal => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(18, 18, 18)))
                    .show(ctx, |ui| {
                        self.render_terminal(ui);
                    });
            }
            Tab::Sessions => {
                egui::CentralPanel::default().show(ctx, |ui| {
                    self.sessions.list_ui(ui);
                    if ui.button("Add Session").clicked() {
                        self.sessions.show_add_dialog = true;
                    }
                });
                if self.sessions.show_add_dialog {
                    self.sessions.add_dialog_ui(ctx);
                }
            }
            Tab::Macros => {
                egui::CentralPanel::default().show(ctx, |ui| {
                    self.macros.list_ui(ui);
                    ui.separator();
                    self.macros.detail_ui(ui);
                    if ui.button("Add Macro").clicked() {
                        self.macros.show_add_dialog = true;
                    }
                });
                if self.macros.show_add_dialog {
                    self.macros.add_dialog_ui(ctx);
                }

                // Handle pending macro payload after rendering the Macros tab.
                if let Some(payload) = self.macros.pending_payload.take() {
                    self.terminal.send_payload(payload);
                }
            }
        }

        // Keep repainting while background transport data is streaming in.
        if self.terminal.drain_repaint_pings() {
            ctx.request_repaint();
        }
    }
}
