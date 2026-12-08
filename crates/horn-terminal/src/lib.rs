//! # horn-terminal
//! VT100/xterm escape sequence parser & screen buffer for the Horn terminal emulator.
//!
//! ## Coordinate convention
//! * **Internal storage (row, col)** is **0-based**: `row 0` = top row, `col 0` = leftmost column.
//! * ANSI CSI sequences are **1-based** (e.g. `\x1b[5;10H`).
//!   - On cursor positioning (`CUP`/`HVP`) the parser subtracts 1 from each parameter before
//!     applying it to `cursor.row` / `cursor.col`.
//!   - All public APIs that accept coordinates must convert 1-based → 0-based.

mod screen;
pub mod ansi_parser;

pub use screen::{Cell, Color, CursorStyle, MouseReportMode, ScreenBuffer, indexed_to_rgb};
pub use ansi_parser::AnsiParser;
