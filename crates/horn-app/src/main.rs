//! Horn Terminal — Minimal egui window (Phase 0 bootstrap)
//!
//! Proves the macOS → Windows cross-compilation pipeline.

// Suppress the console window on Windows release builds (GUI app, not CLI).
// Without this, a black console window flashes/stays open behind the egui window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Note: horn-core dependency intentionally listed but not yet used in source code.
// It will be populated with ISessionTransport, VT100 parser, etc. in Phase 1+.
use eframe::egui;

fn main() -> eframe::Result {
    // Best-effort env_logger init — safe on first call even if not configured.
    let _ = std::env::var("RUST_LOG");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Horn Terminal"),
        ..Default::default()
    };

    eframe::run_native(
        "Horn Terminal",
        options,
        Box::new(|_cc| Ok(Box::new(HornApp))),
    )
}

struct HornApp;

impl eframe::App for HornApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.heading("Hello from Horn");
            });
        });
    }
}
