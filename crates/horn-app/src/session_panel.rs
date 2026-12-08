//! Session Manager panel — CRUD UI for connection profiles.
//!
//! Uses horn_core::SessionStore / SessionProfile and the protect_secret helper.

use eframe::egui;
use horn_core::{ConnectionKind, SecureStoreError, SessionProfile, SessionStore};
use std::path::PathBuf;

// ─────────────────── State ───────────────────

/// Persistent state for the SessionManager panel.
pub struct SessionPanelState {
    pub store: SessionStore,
    store_path: PathBuf,
    pub selected_id: Option<String>,
    // Add-dialog (shown as an egui::Area overlay).
    pub show_add_dialog: bool,
    new_kind: ConnectionKind,
    new_name: String,
    new_host: String,
    new_port: String,
    new_username: String,
    new_password: String,
    new_com_port: String,
    new_baud_rate: String,
}

// ─────────────────── impl ───────────────────

impl SessionPanelState {
    /// Load persisted sessions; fall back to empty store.
    pub fn new() -> Self {
        let store_path = PathBuf::from("./config/sessions.json");
        let store = SessionStore::load(&store_path).unwrap_or_else(|e| {
            eprintln!("horn-app: failed to load sessions from {:?}: {}", store_path, e);
            SessionStore::new()
        });
        Self {
            store,
            store_path,
            selected_id: None,
            show_add_dialog: false,
            new_kind: ConnectionKind::Ssh,
            new_name: String::new(),
            new_host: String::new(),
            new_port: String::new(),
            new_username: String::new(),
            new_password: String::new(),
            new_com_port: String::new(),
            new_baud_rate: "115200".to_string(),
        }
    }

    /// Persist current state to disk.
    pub fn save(&mut self) {
        if let Err(e) = self.store.save(&self.store_path) {
            eprintln!("horn-app: failed to save sessions: {}", e);
        }
    }

    fn kind_label(k: ConnectionKind) -> &'static str {
        match k {
            ConnectionKind::Ssh => "SSH",
            ConnectionKind::Console => "Console",
            ConnectionKind::Serial => "Serial",
        }
    }

    pub fn reset_add_form(&mut self) {
        self.new_name.clear();
        self.new_kind = ConnectionKind::Ssh;
        self.new_host.clear();
        self.new_port.clear();
        self.new_username.clear();
        self.new_password.clear();
        self.new_com_port.clear();
        self.new_baud_rate = "115200".to_string();
    }

    // ── Validation ────────────────────────────

    fn validate_add(&self) -> Option<String> {
        if self.new_name.trim().is_empty() {
            return Some("Session name cannot be empty.".into());
        }
        if self.new_kind != ConnectionKind::Serial && self.new_host.trim().is_empty() {
            return Some("Host is required for this connection type.".into());
        }
        if self.new_kind == ConnectionKind::Serial && self.new_com_port.trim().is_empty() {
            return Some("COM Port is required for Serial connections.".into());
        }
        None
    }

    // ── Public UI methods ─────────────────────

    /// Render the session **list** into the given Ui (called from parent).
    /// Returns `true` if the user selected a different session.
    pub fn list_ui(&mut self, ui: &mut egui::Ui) -> bool {
        ui.heading("Session Profiles");
        ui.separator();

        let mut changed = false;

        if self.store.sessions.is_empty() {
            ui.label("No sessions yet.");
            return changed;
        }

        for profile in &self.store.sessions {
            let label = format!(
                "{}\n{}",
                profile.name,
                match (profile.kind, &profile.host, profile.port) {
                    (ConnectionKind::Serial, _, _) => {
                        format!("Serial ({})", profile.com_port.as_deref().unwrap_or("?"))
                    }
                    (_, Some(host), port) => format!(
                        "{} {}",
                        Self::kind_label(profile.kind),
                        match port {
                            Some(p) => format!("{host}:{p}"),
                            None => host.clone(),
                        }
                    ),
                    _ => Self::kind_label(profile.kind).into(),
                }
            );

            let selected = self.selected_id.as_deref() == Some(&profile.id);
            if ui.selectable_label(selected, &label).clicked() {
                self.selected_id = Some(profile.id.clone());
                changed = true;
            }
        }

        changed
    }

    /// Render the add-dialog as a **modal area**. Call from within an egui::Area block.
    pub fn add_dialog_ui(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_add_dialog = false;
        }

        egui::Area::new(egui::Id::new("add_session_area"))
            .order(egui::Order::Foreground)
            .default_pos(egui::pos2(300.0, 150.0))
            .show(ctx, |ui| {
                self.build_add_frame(ui);
            });
    }

    fn build_add_frame(&mut self, ui: &mut egui::Ui) {
        let mut error: Option<String> = None;
        let mut port_error = false;
        let mut baud_error = false;

        // ── Header row ──
        ui.horizontal(|ui| {
            ui.heading("New Session");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("\u{2715}").clicked() {
                    self.show_add_dialog = false;
                }
            });
        });
        ui.separator();

        // ── Connection type ──
        egui::ComboBox::from_id_salt("new_kind")
            .selected_text(Self::kind_label(self.new_kind))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.new_kind, ConnectionKind::Ssh, "SSH");
                ui.selectable_value(&mut self.new_kind, ConnectionKind::Console, "Console");
                ui.selectable_value(&mut self.new_kind, ConnectionKind::Serial, "Serial");
            });

        // ── Name (always) ──
        ui.add_space(6.0);
        ui.label("Name:");
        ui.text_edit_singleline(&mut self.new_name);

        if self.new_kind != ConnectionKind::Serial {
            // SSH / Console fields
            ui.horizontal(|ui| {
                ui.label("Host:");
                ui.text_edit_singleline(&mut self.new_host);
            });
            ui.horizontal(|ui| {
                ui.label("Port:");
                let mut port_val = self.new_port.clone();
                ui.add(egui::TextEdit::singleline(&mut port_val).hint_text("22"));
                if !port_val.is_empty() && port_val.parse::<u16>().is_err() {
                    port_error = true;
                }
                self.new_port = port_val;
            });

            ui.horizontal(|ui| {
                ui.label("Username:");
                ui.text_edit_singleline(&mut self.new_username);
            });

            ui.horizontal(|ui| {
                ui.label("Password:");
                let mut pw = self.new_password.clone();
                ui.add(egui::TextEdit::singleline(&mut pw).password(true));
                self.new_password = pw;
            });
        } else {
            // Serial-only fields
            ui.horizontal(|ui| {
                ui.label("COM Port:");
                ui.text_edit_singleline(&mut self.new_com_port);
            });
            ui.horizontal(|ui| {
                ui.label("Baud Rate:");
                let mut baud = self.new_baud_rate.clone();
                ui.add(egui::TextEdit::singleline(&mut baud).hint_text("115200"));
                if !baud.is_empty() && baud.parse::<u32>().is_err() {
                    baud_error = true;
                }
                self.new_baud_rate = baud;
            });
        }

        // Error banner (port/baud validation)
        if port_error || baud_error {
            let msg = if port_error { "Port must be valid (0-65535)." } else { "Baud rate must be valid." };
            ui.label(egui::RichText::new(msg).color(egui::Color32::RED));
        }

        // ── Buttons ──
        ui.separator();
        ui.horizontal_centered(|ui| {
            if ui.add(egui::Button::new("Save").min_size([80.0, 26.0].into())).clicked() {
                error = self.validate_add();
                if let Some(e) = &error {
                    eprintln!("horn-app: {}", e);
                } else {
                    self.do_create();
                }
            }
        });

        if let Some(msg) = error {
            ui.label(egui::RichText::new(msg).color(egui::Color32::RED));
        }
    }

    fn do_create(&mut self) {
        let mut profile = SessionProfile {
            id: uuid::Uuid::new_v4().to_string(),
            name: self.new_name.trim().to_string(),
            kind: self.new_kind,
            host: none_if_empty(self.new_host.trim()),
            port: self.new_port.trim().parse().ok(),
            username: none_if_empty(self.new_username.trim()),
            com_port: none_if_empty(self.new_com_port.trim()),
            baud_rate: self.new_baud_rate.trim().parse().ok(),
            encrypted_password: None,
            private_key_path: None,
            encrypted_passphrase: None,
            created_at: Some(chrono::Utc::now().to_rfc3339()),
            last_used: None,
        };

        if !self.new_password.is_empty() {
            match horn_core::protect_secret(&self.new_password) {
                Ok(encrypted) => profile.encrypted_password = Some(encrypted),
                Err(SecureStoreError::EncryptionError(msg)) => {
                    eprintln!("horn-app: encrypt failed: {}", msg);
                }
                Err(e) => {
                    eprintln!("horn-app: protect_secret error: {}", e);
                }
            }
        }

        self.store.add(profile);
        self.save();
        self.show_add_dialog = false;
        self.reset_add_form();
    }
}

// ─────────────────── helpers ───────────────────

fn none_if_empty(s: &str) -> Option<String> {
    if s.is_empty() { None } else { Some(s.to_string()) }
}
