//! Horn — cross-platform terminal client. egui/eframe 0.33 UI entry point.

use eframe::egui;
use horn_terminal::{AnsiParser, Color as TColor};
use horn_transport::{ConnectionStatus, ConsoleConfig, ConsoleTransport, Transport, TransportEvent};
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

/// Bridges tokio-async Transport events into the egui UI thread.
struct TerminalState {
    parser: Arc<Mutex<AnsiParser>>,
    transport: ConsoleTransport,
    status: Arc<Mutex<ConnectionStatus>>,
    repaint_rx: std_mpsc::Receiver<()>,
    rt: tokio::runtime::Runtime,
}

impl TerminalState {
    fn new() -> Self {
        let parser = Arc::new(Mutex::new(AnsiParser::new(24, 80)));
        let mut transport = ConsoleTransport::new(ConsoleConfig::default());
        let status = Arc::new(Mutex::new(ConnectionStatus::Disconnected));
        let (repaint_tx, repaint_rx) = std_mpsc::channel::<()>();

        let rt = tokio::runtime::Runtime::new().expect("failed to start tokio runtime");

        // Spawn the background task that pumps TransportEvents into the parser.
        if let Some(mut receiver) = transport.take_receiver() {
            let parser_bg = parser.clone();
            rt.spawn(async move {
                while let Some(event) = receiver.recv().await {
                    if let TransportEvent::Data(bytes) = event {
                        parser_bg.lock().feed(&bytes);
                        let _ = repaint_tx.send(());
                    }
                }
            });
        }

        Self { parser, transport, status, repaint_rx, rt }
    }

    fn connect(&mut self) {
        *self.status.lock() = ConnectionStatus::Connecting;
        let result = self.rt.block_on(self.transport.connect());
        *self.status.lock() = match result {
            Ok(()) => ConnectionStatus::Connected,
            Err(e) => {
                eprintln!("horn-app: connect failed: {e}");
                ConnectionStatus::Disconnected
            }
        };
    }

    fn disconnect(&mut self) {
        self.transport.disconnect();
        *self.status.lock() = ConnectionStatus::Disconnected;
    }

    fn send_bytes(&mut self, bytes: Vec<u8>) {
        if *self.status.lock() != ConnectionStatus::Connected {
            return;
        }
        let _ = self.rt.block_on(self.transport.send(&bytes));
    }

    /// Drain any pending repaint pings (non-blocking). Returns true if any arrived.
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
        ui.horizontal(|ui| {
            let label = match status {
                ConnectionStatus::Disconnected => "Disconnected",
                ConnectionStatus::Connecting => "Connecting...",
                ConnectionStatus::Connected => "Connected",
            };
            ui.label(format!("Status: {label}"));
            if status == ConnectionStatus::Connected {
                if ui.button("Disconnect").clicked() {
                    self.terminal.disconnect();
                }
            } else if ui.button("Connect").clicked() {
                self.terminal.connect();
            }
        });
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
                if cell.bg != TColor::Default {
                    painter.rect_filled(cell_rect, 0.0, Self::to_color32(cell.bg));
                }
                if cell.ch != ' ' {
                    painter.text(
                        egui::pos2(x, y),
                        egui::Align2::LEFT_TOP,
                        cell.ch,
                        font_id.clone(),
                        Self::to_color32(cell.fg),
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

        match self.tab {
            Tab::Terminal => {
                self.handle_keyboard_input(ctx);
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
            }
        }

        // Keep repainting while background transport data is streaming in.
        if self.terminal.drain_repaint_pings() {
            ctx.request_repaint();
        }
    }
}
