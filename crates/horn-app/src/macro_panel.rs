//! Macro panel — CRUD UI for macros + trigger button.
//!
//! Uses horn_macro::{Macro, MacroStore, MacroType, TextData} and save/load
//! to ./config/macros.json.

use eframe::egui;
use horn_macro::{Macro, MacroStore, MacroType, TextData};
use std::path::PathBuf;

// ─────────────────── State ───────────────────

/// Persistent state for the macro panel.
pub struct MacroPanelState {
    pub store: MacroStore,
    store_path: PathBuf,
    pub selected_id: Option<String>,
    pub last_triggered: Option<String>,
    /// Pending payload to send via terminal on next update cycle.
    pub pending_payload: Option<Vec<(Vec<u8>, u64)>>,
    // Add-text-macro dialog (modal area).
    pub show_add_dialog: bool,
    new_macro_name: String,
    new_macro_content: String,
}

// ─────────────────── impl ───────────────────

impl MacroPanelState {
    /// Load persisted macros; fall back to empty store.
    pub fn new() -> Self {
        let store_path = PathBuf::from("./config/macros.json");
        let store = MacroStore::load(&store_path).unwrap_or_else(|e| {
            eprintln!("horn-app: failed to load macros from {:?}: {}", store_path, e);
            MacroStore::default()
        });
        Self {
            store,
            store_path,
            selected_id: None,
            last_triggered: None,
            pending_payload: None,
            show_add_dialog: false,
            new_macro_name: String::new(),
            new_macro_content: String::new(),
        }
    }

    /// Persist current state to disk.
    pub fn save(&mut self) {
        if let Err(e) = self.store.save(&self.store_path) {
            eprintln!("horn-app: failed to save macros: {}", e);
        }
    }

    fn macro_type_label(d: &MacroType) -> &'static str {
        match d {
            MacroType::Text(_) => "Text",
            MacroType::Hex(_) => "Hex",
            MacroType::Sequence { .. } => "Sequence",
        }
    }

    pub fn reset_add_form(&mut self) {
        self.new_macro_name.clear();
        self.new_macro_content.clear();
    }

    /// Convert a macro into a list of (bytes, delay_ms) pairs.
    /// Text/Hex → single entry with delay=0 (appends line_ending if present).
    /// Sequence → one entry per step with its specified delay_ms between steps.
    pub fn macro_to_payload(m: &Macro) -> Vec<(Vec<u8>, u64)> {
        match &m.data {
            MacroType::Text(td) => {
                let mut bytes = td.content.as_bytes().to_vec();
                if let Some(le) = &m.line_ending {
                    bytes.extend_from_slice(le.as_bytes());
                }
                vec![(bytes, 0)]
            }
            MacroType::Hex(hd) => {
                vec![(hd.hex_content.clone(), 0)]
            }
            MacroType::Sequence { steps } => {
                steps.iter()
                    .map(|s| (s.send.as_bytes().to_vec(), s.delay_ms))
                    .collect()
            }
        }
    }

    // ── Public UI methods ─────────────────────

    /// Render the macro **list** into the given Ui.
    pub fn list_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Macro Library");
        ui.separator();

        if self.store.macros.is_empty() {
            ui.label("No macros yet.");
            return;
        }

        let mut remove_id: Option<String> = None;

        for macro_ in &self.store.macros {
            let label = format!(
                "{}\n{}",
                macro_.name,
                Self::macro_type_label(&macro_.data)
            );

            let selected = self.selected_id.as_deref() == Some(&macro_.id);
            if ui.selectable_label(selected, &label).clicked() {
                self.selected_id = Some(macro_.id.clone());
            }

            // Delete button per item.
            if ui.small_button("\u{2715}").clicked() {
                remove_id = Some(macro_.id.clone());
            }
        }

        if let Some(id) = remove_id {
            self.store.macros.retain(|m| m.id != id);
            if self.selected_id.as_deref() == Some(&id) {
                self.selected_id = None;
            }
            self.save();
        }
    }

    /// Render the macro **detail** into the given Ui.
    pub fn detail_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(macro_) = self.selected_id.as_ref().and_then(|id| self.store.macros.iter().find(|m| m.id == *id)).cloned() {
            self.detail_with_macro(ui, &macro_);
        } else {
            ui.vertical_centered(|ui| {
                ui.heading("Select a macro");
                ui.label("or create a new one.");
            });
        }

        // Last-triggered indicator (always visible at bottom)
        if let Some(ref tid) = self.last_triggered {
            if let Some(prim) = self.store.macros.iter().find(|m| m.id == *tid) {
                ui.separator();
                ui.label(format!("Last triggered: {}", prim.name));
            }
        }
    }

    fn detail_with_macro(&mut self, ui: &mut egui::Ui, m: &Macro) {
        ui.vertical_centered(|ui| {
            ui.heading(&m.name);
            ui.separator();
        });

        egui::Grid::new("macro_detail").num_columns(2).show(ui, |ui| {
            ui.strong("ID:");
            ui.monospace(m.id.clone());
            ui.end_row();

            ui.strong("Type:");
            ui.label(Self::macro_type_label(&m.data));
            ui.end_row();

            match &m.data {
                MacroType::Text(td) => {
                    ui.strong("Content:");
                    ui.monospace(td.content.clone());
                    ui.end_row();
                }
                MacroType::Hex(hd) => {
                    let hex = hd.hex_content.iter().map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join(" ");
                    ui.strong("Content (hex):");
                    ui.monospace(hex);
                    ui.end_row();
                }
                MacroType::Sequence { steps } => {
                    let step_info = steps.iter()
                        .map(|s| format!("send=\"{}\" delay={}ms", s.send, s.delay_ms))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    ui.strong("Steps:");
                    ui.monospace(step_info);
                    ui.end_row();
                }
            }

            ui.strong("Line Ending:");
            ui.label(m.line_ending.as_deref().unwrap_or("-"));
            ui.end_row();

            ui.strong("Hotkey:");
            ui.label(m.hotkey.as_deref().unwrap_or("-"));
            ui.end_row();

            ui.strong("Group:");
            ui.label(m.group.as_deref().unwrap_or("-"));
            ui.end_row();
        });

        // Trigger button
        ui.separator();
        if ui.add(egui::Button::new("\u{25B6} Trigger").min_size([160.0, 32.0].into())).clicked() {
            self.last_triggered = Some(m.id.clone());
            self.pending_payload = Some(Self::macro_to_payload(m));
        }
    }

    /// Render the add-dialog as a **modal area**. Call from within an egui::Area block.
    pub fn add_dialog_ui(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_add_dialog = false;
        }

        egui::Area::new(egui::Id::new("add_macro_area"))
            .order(egui::Order::Foreground)
            .default_pos(egui::pos2(300.0, 150.0))
            .show(ctx, |ui| {
                self.build_add_frame(ui);
            });
    }

    fn build_add_frame(&mut self, ui: &mut egui::Ui) {
        let mut error: Option<String> = None;

        // ── Header row ──
        ui.horizontal(|ui| {
            ui.heading("New Text Macro");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("\u{2715}").clicked() {
                    self.show_add_dialog = false;
                }
            });
        });
        ui.separator();

        // ── Name ──
        ui.label("Name:");
        ui.text_edit_singleline(&mut self.new_macro_name);

        // ── Content (multi-line) ──
        ui.add_space(4.0);
        let height = 3.0 * ui.spacing().interact_size.y + 20.0;
        ui.scope(|ui| {
            ui.set_min_size(egui::vec2(ui.available_width(), height));
            ui.text_edit_multiline(&mut self.new_macro_content);
        });

        // ── Buttons ──
        ui.separator();
        ui.horizontal_centered(|ui| {
            if ui.add(egui::Button::new("Save").min_size([80.0, 26.0].into())).clicked() {
                if self.new_macro_name.trim().is_empty() {
                    error = Some("Macro name cannot be empty.".into());
                } else {
                    self.do_create_text_macro();
                }
            }
        });

        if let Some(msg) = error {
            ui.label(egui::RichText::new(msg).color(egui::Color32::RED));
        }
    }

    fn do_create_text_macro(&mut self) {
        let macro_ = Macro {
            id: uuid::Uuid::new_v4().to_string(),
            name: self.new_macro_name.trim().to_string(),
            data: MacroType::Text(TextData {
                content: self.new_macro_content.clone(),
            }),
            line_ending: Some("\n".into()),
            hotkey: None,
            group: None,
        };

        self.store.macros.push(macro_);
        self.save();
        self.show_add_dialog = false;
        self.reset_add_form();
    }
}
