//! Screen buffer: 2-D cell grid + scrollback ring buffer + cursor state.
//!
//! All coordinates (row, col) are **0-based** internally.

use std::collections::VecDeque;

/// A single ANSI colour slot — basic 16 colours + 256-indexed + 24-bit truecolor + default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    /// Colour is "terminal default" (not overridden by SGR).
    #[default]
    Default,
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,   // black in bold / bright variants
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
    /// 256-colour indexed palette slot (`\x1b[38;5;Nm` / `\x1b[48;5;Nm`).
    Indexed(u8),
    /// 24-bit truecolor (`\x1b[38;2;r;g;bm` / `\x1b[48;2;r;g;bm`).
    Rgb(u8, u8, u8),
}

impl Color {
    /// Convert an SGR colour parameter (u32) to a `Color`, or `None` if unsupported.
    fn from_sgr_param(code: u32) -> Option<Self> {
        match code {
            30..=37 => Some(match code - 30 {
                0 => Color::Black,
                1 => Color::Red,
                2 => Color::Green,
                3 => Color::Yellow,
                4 => Color::Blue,
                5 => Color::Magenta,
                6 => Color::Cyan,
                7 => Color::White,
                _ => unreachable!(),
            }),
            40..=47 => Some(match code - 40 {
                0 => Color::Black,
                1 => Color::Red,
                2 => Color::Green,
                3 => Color::Yellow,
                4 => Color::Blue,
                5 => Color::Magenta,
                6 => Color::Cyan,
                7 => Color::White,
                _ => unreachable!(),
            }),
            90..=97 => Some(match code - 90 {
                0 => Color::BrightBlack,
                1 => Color::BrightRed,
                2 => Color::BrightGreen,
                3 => Color::BrightYellow,
                4 => Color::BrightBlue,
                5 => Color::BrightMagenta,
                6 => Color::BrightCyan,
                7 => Color::BrightWhite,
                _ => unreachable!(),
            }),
            100..=107 => Some(match code - 100 {
                0 => Color::BrightBlack,
                1 => Color::BrightRed,
                2 => Color::BrightGreen,
                3 => Color::BrightYellow,
                4 => Color::BrightBlue,
                5 => Color::BrightMagenta,
                6 => Color::BrightCyan,
                7 => Color::BrightWhite,
                _ => unreachable!(),
            }),
            _ => None,
        }
    }

    /// Resolve this colour to a concrete 24-bit RGB triple, using the standard
    /// xterm 256-colour palette for named/indexed slots. `Default` resolves to
    /// `None` — callers should substitute their own theme default.
    pub fn to_rgb24(&self) -> Option<(u8, u8, u8)> {
        match self {
            Color::Default => None,
            Color::Black => Some((0, 0, 0)),
            Color::Red => Some((205, 49, 49)),
            Color::Green => Some((13, 188, 121)),
            Color::Yellow => Some((229, 229, 16)),
            Color::Blue => Some((36, 114, 200)),
            Color::Magenta => Some((188, 63, 188)),
            Color::Cyan => Some((17, 168, 205)),
            Color::White => Some((229, 229, 229)),
            Color::BrightBlack => Some((102, 102, 102)),
            Color::BrightRed => Some((241, 76, 76)),
            Color::BrightGreen => Some((35, 209, 139)),
            Color::BrightYellow => Some((245, 245, 67)),
            Color::BrightBlue => Some((59, 142, 234)),
            Color::BrightMagenta => Some((214, 112, 214)),
            Color::BrightCyan => Some((41, 184, 219)),
            Color::BrightWhite => Some((255, 255, 255)),
            Color::Indexed(idx) => Some(indexed_to_rgb(*idx)),
            Color::Rgb(r, g, b) => Some((*r, *g, *b)),
        }
    }
}

/// Map a 256-colour xterm palette index to its standard 24-bit RGB value.
///
/// * 0-15: the 16 basic ANSI colours (same values as [`Color::to_rgb24`]).
/// * 16-231: a 6×6×6 colour cube (`16 + 36r + 6g + b`).
/// * 232-255: a 24-step grayscale ramp.
pub fn indexed_to_rgb(idx: u8) -> (u8, u8, u8) {
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    if idx < 16 {
        BASIC[idx as usize]
    } else if idx < 232 {
        let n = idx - 16;
        let r = n / 36;
        let g = (n % 36) / 6;
        let b = n % 6;
        // xterm's 6-step cube levels: 0, 95, 135, 175, 215, 255.
        let step = |v: u8| -> u8 {
            if v == 0 { 0 } else { 55 + v * 40 }
        };
        (step(r), step(g), step(b))
    } else {
        // 232..=255: grayscale ramp, 8..238 in steps of 10.
        let level = 8 + (idx - 232) as u16 * 10;
        let v = level.min(255) as u8;
        (v, v, v)
    }
}

/// A single cell in the screen buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// Unicode scalar value (acts as codepoint for BMP).
    pub ch: char,
    /// Foreground colour.
    pub fg: Color,
    /// Background colour.
    pub bg: Color,
    /// Bold / increased intensity (SGR 1).
    pub bold: bool,
    /// Underline (SGR 4).
    pub underline: bool,
    /// Reverse video — fg/bg swapped when rendering (SGR 7).
    pub reverse: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            fg: Color::Default,
            bg: Color::Default,
            bold: false,
            underline: false,
            reverse: false,
        }
    }
}

/// Current cursor position and attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    /// 0-based row index (0 = top).
    pub row: usize,
    /// 0-based column index (0 = left).
    pub col: usize,
    /// Foreground / background defaults for the current attribute state.
    pub fg: Color,
    pub bg: Color,
}

impl Default for CursorState {
    fn default() -> Self {
        CursorState {
            row: 0,
            col: 0,
            fg: Color::Default,
            bg: Color::Default,
        }
    }
}

/// Visual cursor rendering style set via DECSCUSR (`CSI Ps SP q`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    BlinkBlock,
    SteadyBlock,
    BlinkUnderline,
    SteadyUnderline,
    BlinkBar,
    SteadyBar,
}

impl Default for CursorStyle {
    fn default() -> Self {
        CursorStyle::BlinkBlock
    }
}

impl CursorStyle {
    /// Decode the DECSCUSR `Ps` parameter (0/1 = blink block, 2 = steady block,
    /// 3 = blink underline, 4 = steady underline, 5 = blink bar, 6 = steady bar).
    pub fn from_decscusr(ps: u32) -> Self {
        match ps {
            0 | 1 => CursorStyle::BlinkBlock,
            2 => CursorStyle::SteadyBlock,
            3 => CursorStyle::BlinkUnderline,
            4 => CursorStyle::SteadyUnderline,
            5 => CursorStyle::BlinkBar,
            6 => CursorStyle::SteadyBar,
            _ => CursorStyle::BlinkBlock,
        }
    }
}

/// Mouse-reporting protocol currently requested by the remote application via
/// DECSET, if any. `None` means mouse events should not be sent to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseReportMode {
    #[default]
    None,
    /// Normal X10/VT200 mouse reporting (DECSET 1000/1002/1003), legacy coords.
    Normal,
    /// SGR extended mouse reporting (DECSET 1006) — supports coords > 223.
    Sgr,
}

/// A screen buffer with scrollback support.
///
/// * `grid[row][col]` stores the cell at that position.
/// * `scrollback` is a FIFO queue of rows that have scrolled off the top.
///   Maximum capacity is set at construction (`max_scrollback`).
pub struct ScreenBuffer {
    /// Visible screen: exactly `rows × cols`.
    pub(crate) grid: Vec<Vec<Cell>>,
    /// Dimensions.
    pub rows: usize,
    pub cols: usize,
    /// Cursor position (0-based).
    pub cursor: CursorState,
    /// Current default attributes — updated by SGR, used when writing new cells
    /// or clearing regions.
    pub(crate) default_fg: Color,
    pub(crate) default_bg: Color,
    pub(crate) default_bold: bool,
    pub(crate) default_underline: bool,
    pub(crate) default_reverse: bool,
    /// Historical rows that scrolled above the visible area.
    scrollback: VecDeque<Vec<Cell>>,
    /// Maximum number of scrollback rows (0 = unlimited).
    max_scrollback: usize,
    /// `true` while the alternate screen buffer (DECSET 47/1047/1049) is active.
    alt_mode: bool,
    /// Saved primary-screen grid + cursor while in alternate-screen mode.
    saved_primary: Option<(Vec<Vec<Cell>>, CursorState)>,
    /// Current text cursor rendering style (DECSCUSR).
    pub cursor_style: CursorStyle,
    /// `true` when bracketed paste mode is enabled (DECSET 2004).
    pub bracketed_paste: bool,
    /// Current mouse-reporting protocol requested by the remote app.
    pub mouse_report_mode: MouseReportMode,
}

impl ScreenBuffer {
    // ------------------------------------------------------------------
    // Construction
    // ------------------------------------------------------------------

    /// Create a new screen buffer with the given dimensions.
    pub fn new(rows: usize, cols: usize, max_scrollback: usize) -> Self {
        let empty_row = vec![Cell::default(); cols];
        ScreenBuffer {
            grid: (0..rows).map(|_| empty_row.clone()).collect(),
            rows,
            cols,
            cursor: CursorState::default(),
            default_fg: Color::Default,
            default_bg: Color::Default,
            default_bold: false,
            default_underline: false,
            default_reverse: false,
            scrollback: VecDeque::new(),
            max_scrollback,
            alt_mode: false,
            saved_primary: None,
            cursor_style: CursorStyle::default(),
            bracketed_paste: false,
            mouse_report_mode: MouseReportMode::default(),
        }
    }

    // ------------------------------------------------------------------
    // Cell access helpers
    // ------------------------------------------------------------------

    /// Mutable reference to a cell at (row, col). Panics if out of bounds.
    #[allow(dead_code)]
    fn cell_mut(&mut self, row: usize, col: usize) -> &mut Cell {
        &mut self.grid[row][col]
    }

    /// Get a copy of the cell at (row, col). Panics if out of bounds.
    fn cell(&self, row: usize, col: usize) -> Cell {
        self.grid[row][col]
    }

    // ------------------------------------------------------------------
    // Cursor movement
    // ------------------------------------------------------------------

    /// Move cursor down by `n` rows (CUA — cursor forward in ANSI).
    pub fn cursor_down(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.cursor.row = (self.cursor.row + n).min(self.rows - 1);
    }

    /// Move cursor up by `n` rows (CUP with param P=U).
    pub fn cursor_up(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.cursor.row = self.cursor.row.saturating_sub(n);
    }

    /// Move cursor forward by `n` columns (CUF).
    pub fn cursor_forward(&mut self, n: usize) {
        self.cursor.col = (self.cursor.col + n).min(self.cols - 1);
    }

    /// Move cursor back by `n` columns (CUB).
    pub fn cursor_back(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.cursor.col = self.cursor.col.saturating_sub(n);
    }

    /// Absolute cursor position — ANSI CUP / HVP.
    /// `row` and `col` are **1-based** (ANSI convention). Converted to 0-based.
    pub fn cursor_position(&mut self, row: usize, col: usize) {
        // Convert 1-based ANSI → 0-based internal
        let r = row.saturating_sub(1).min(self.rows - 1);
        let c = col.saturating_sub(1).min(self.cols - 1);
        self.cursor.row = r;
        self.cursor.col = c;
    }

    // ------------------------------------------------------------------
    // Character write (auto-wrap on the right edge)
    // ------------------------------------------------------------------

    /// Write a single character at the current cursor position.
    /// Auto-wraps: if `col >= cols`, advances to the start of the next line
    /// before writing (like real terminal emulators).
    pub fn write_char(&mut self, ch: char) {
        // Auto-wrap: if already past the right edge, move to next line.
        // Use include_cr=true so the column resets to 0 before writing
        // (plain LF via new_line(false) intentionally keeps the column).
        if self.cursor.col >= self.cols {
            self.new_line(true);
        }

        let row = self.cursor.row;
        let col = self.cursor.col;

        let mut cell = Cell::default();
        cell.ch = ch;
        cell.fg = self.default_fg;
        cell.bg = self.default_bg;
        cell.bold = self.default_bold;
        cell.underline = self.default_underline;
        cell.reverse = self.default_reverse;
        self.grid[row][col] = cell;
        self.cursor.col += 1;
    }

    /// Handle \r — carriage return: move cursor to column 0 of current row.
    pub fn carriage_return(&mut self) {
        self.cursor.col = 0;
    }

    /// Handle \n (LF) — line feed. Optionally include CR (DEC NL mode).
    pub fn line_feed(&mut self) {
        self.new_line(false);
    }

    /// Handle DEC newline: combine CR + LF atomically.
    pub fn dec_new_line(&mut self) {
        self.new_line(true);
    }

    fn new_line(&mut self, include_cr: bool) {
        if include_cr {
            self.cursor.col = 0;
        }
        self.cursor.row += 1;
        if self.cursor.row >= self.rows {
            // Scroll up: push visible last row into scrollback tail.
            let scrolled = self.grid.pop();
            if scrolled.is_some() && self.max_scrollback > 0 {
                self.scrollback.push_back(scrolled.unwrap());
                // Trim old entries if over limit.
                while self.scrollback.len() > self.max_scrollback {
                    self.scrollback.pop_front();
                }
            }
            // Insert a new empty row at the top.
            let empty_row = vec![Cell::default(); self.cols];
            self.grid.insert(0, empty_row);
            self.cursor.row = self.rows - 1;
        }
    }

    // ------------------------------------------------------------------
    // Erase operations
    // ------------------------------------------------------------------

    /// ED (Erase in Display): mode 2 = erase entire display.
    pub fn erase_display(&mut self) {
        for row in &mut self.grid {
            for cell in row.iter_mut() {
                *cell = Cell::default();
            }
        }
        // Also reset cursor to home.
        self.cursor.row = 0;
        self.cursor.col = 0;
    }

    /// ED mode 0: erase from cursor to end of display.
    pub fn erase_from_cursor_to_end(&mut self) {
        let row = self.cursor.row;
        // Erase rest of current line.
        for col in self.cursor.col..self.cols {
            self.grid[row][col] = Cell::default();
        }
        // Erase all subsequent lines completely.
        for r in (row + 1)..self.rows {
            for cell in self.grid[r].iter_mut() {
                *cell = Cell::default();
            }
        }
    }

    /// EL (Erase in Line) mode 0: erase from cursor to end of line.
    pub fn erase_to_end_of_line(&mut self) {
        let row = self.cursor.row;
        for col in self.cursor.col..self.cols {
            self.grid[row][col] = Cell::default();
        }
    }

    /// EL mode 1: erase from start of line to cursor.
    pub fn erase_to_cursor_of_line(&mut self) {
        let row = self.cursor.row;
        for col in 0..=self.cursor.col.min(self.cols - 1) {
            self.grid[row][col] = Cell::default();
        }
    }

    /// EL mode 2: erase entire line.
    pub fn erase_entire_line(&mut self) {
        let row = self.cursor.row;
        for cell in self.grid[row].iter_mut() {
            *cell = Cell::default();
        }
    }

    // ------------------------------------------------------------------
    // Attribute helpers
    // ------------------------------------------------------------------

    /// Apply SGR reset — restore default foreground/background/attributes.
    pub fn apply_sgr_reset(&mut self) {
        self.default_fg = Color::Default;
        self.default_bg = Color::Default;
        self.default_bold = false;
        self.default_underline = false;
        self.default_reverse = false;
    }

    /// Set foreground colour from a raw SGR parameter value.
    pub fn apply_sgr_fg(&mut self, code: u32) {
        if let Some(c) = Color::from_sgr_param(code) {
            self.default_fg = c;
        }
    }

    /// Set background colour from a raw SGR parameter value.
    pub fn apply_sgr_bg(&mut self, code: u32) {
        if let Some(c) = Color::from_sgr_param(code) {
            self.default_bg = c;
        }
    }

    /// Set the foreground to a 256-colour indexed palette slot (SGR `38;5;N`).
    pub fn apply_sgr_fg_indexed(&mut self, idx: u8) {
        self.default_fg = Color::Indexed(idx);
    }

    /// Set the background to a 256-colour indexed palette slot (SGR `48;5;N`).
    pub fn apply_sgr_bg_indexed(&mut self, idx: u8) {
        self.default_bg = Color::Indexed(idx);
    }

    /// Set the foreground to a 24-bit truecolor value (SGR `38;2;r;g;b`).
    pub fn apply_sgr_fg_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.default_fg = Color::Rgb(r, g, b);
    }

    /// Set the background to a 24-bit truecolor value (SGR `48;2;r;g;b`).
    pub fn apply_sgr_bg_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.default_bg = Color::Rgb(r, g, b);
    }

    /// Reset the foreground colour to terminal default (SGR 39).
    pub fn apply_sgr_fg_default(&mut self) {
        self.default_fg = Color::Default;
    }

    /// Reset the background colour to terminal default (SGR 49).
    pub fn apply_sgr_bg_default(&mut self) {
        self.default_bg = Color::Default;
    }

    /// Set/clear bold (SGR 1 / 22).
    pub fn set_bold(&mut self, on: bool) {
        self.default_bold = on;
    }

    /// Set/clear underline (SGR 4 / 24).
    pub fn set_underline(&mut self, on: bool) {
        self.default_underline = on;
    }

    /// Set/clear reverse video (SGR 7 / 27).
    pub fn set_reverse(&mut self, on: bool) {
        self.default_reverse = on;
    }

    // ------------------------------------------------------------------
    // Alternate screen buffer (DECSET/DECRST 47 / 1047 / 1049)
    // ------------------------------------------------------------------

    /// Switch to the alternate screen buffer, saving the primary screen's
    /// grid and cursor. The alternate screen starts blank. No-op if already
    /// in alternate mode.
    pub fn enter_alternate_screen(&mut self) {
        if self.alt_mode {
            return;
        }
        let empty_row = vec![Cell::default(); self.cols];
        let blank_grid: Vec<Vec<Cell>> = (0..self.rows).map(|_| empty_row.clone()).collect();
        let saved_grid = std::mem::replace(&mut self.grid, blank_grid);
        let saved_cursor = self.cursor;
        self.saved_primary = Some((saved_grid, saved_cursor));
        self.cursor = CursorState::default();
        self.alt_mode = true;
    }

    /// Restore the primary screen buffer and cursor. No-op if not in
    /// alternate mode.
    pub fn exit_alternate_screen(&mut self) {
        if let Some((grid, cursor)) = self.saved_primary.take() {
            self.grid = grid;
            self.cursor = cursor;
            self.alt_mode = false;
        }
    }

    /// `true` while the alternate screen buffer is active.
    pub fn is_alternate_screen(&self) -> bool {
        self.alt_mode
    }

    // ------------------------------------------------------------------
    // Cursor style / bracketed paste / mouse reporting mode setters
    // ------------------------------------------------------------------

    /// Apply a DECSCUSR cursor-style parameter.
    pub fn set_cursor_style(&mut self, ps: u32) {
        self.cursor_style = CursorStyle::from_decscusr(ps);
    }

    /// Enable/disable bracketed paste mode (DECSET/DECRST 2004).
    pub fn set_bracketed_paste(&mut self, on: bool) {
        self.bracketed_paste = on;
    }

    /// Set the mouse-reporting mode (DECSET/DECRST 1000/1002/1003/1006).
    pub fn set_mouse_report_mode(&mut self, mode: MouseReportMode) {
        self.mouse_report_mode = mode;
    }

    // ------------------------------------------------------------------
    // Render / inspection helpers (no-op on scrollback yet)
    // ------------------------------------------------------------------

    /// Return a human-readable snapshot of the visible screen.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for row in &self.grid {
            for cell in row {
                if cell.ch == '\0' {
                    out.push(' '); // null → space
                } else {
                    out.push(cell.ch);
                }
            }
            out.push('\n');
        }
        out
    }

    /// Total number of rows including scrollback.
    pub fn total_rows(&self) -> usize {
        self.rows + self.scrollback.len()
    }

    /// Iterator over the visible grid rows (for renderer).
    pub fn grid_iter(&self) -> impl Iterator<Item = &[Cell]> {
        self.grid.iter().map(|r| r.as_slice())
    }

    /// Set cell directly (used for tests and advanced features).
    pub fn set_cell(&mut self, row: usize, col: usize, ch: char, fg: Color, bg: Color) {
        if row < self.rows && col < self.cols {
            let mut cell = Cell::default();
            cell.ch = ch;
            cell.fg = fg;
            cell.bg = bg;
            self.grid[row][col] = cell;
        }
    }

    /// Get cursor row (0-based).
    pub fn cursor_row(&self) -> usize {
        self.cursor.row
    }

    /// Get cursor column (0-based).
    pub fn cursor_col(&self) -> usize {
        self.cursor.col
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // ScreenBuffer unit tests
    // ------------------------------------------------------------------

    #[test]
    fn test_new_buffer_defaults() {
        let buf = ScreenBuffer::new(24, 80, 5000);
        assert_eq!(buf.cursor_row(), 0);
        assert_eq!(buf.cursor_col(), 0);
        assert_eq!(buf.render().chars().next().unwrap(), ' ');
    }

    #[test]
    fn test_write_char_at_home() {
        let mut buf = ScreenBuffer::new(5, 10, 0);
        buf.write_char('A');
        assert_eq!(buf.cursor_col(), 1);
        assert_eq!(buf.grid[0][0].ch, 'A');
    }

    #[test]
    fn test_write_and_wrap() {
        let mut buf = ScreenBuffer::new(3, 5, 0); // 5-col rows
        for ch in "ABCDE".chars() {
            buf.write_char(ch);
        }
        // Cursor at col=5, which equals cols → wrap triggers on next write.
        assert_eq!(buf.cursor_col(), 5);
        buf.write_char('F'); // should wrap to next line
        assert_eq!(buf.cursor_row(), 1);
        assert_eq!(buf.cursor_col(), 1);
    }

    #[test]
    fn test_carriage_return() {
        let mut buf = ScreenBuffer::new(5, 10, 0);
        for _ in 0..8 {
            buf.write_char('X');
        }
        assert_eq!(buf.cursor_col(), 8);
        buf.carriage_return();
        assert_eq!(buf.cursor_col(), 0);
    }

    #[test]
    fn test_line_feed_scroll() {
        let mut buf = ScreenBuffer::new(3, 10, 5000);
        // Fill first two rows.
        for r in 0..2 {
            for c in 0..10 {
                buf.grid[r][c] = Cell { ch: (b'A' + c as u8) as char, ..Default::default() };
            }
        }
        // Feed LF three times → rows scroll.
        buf.line_feed();
        buf.line_feed();
        buf.line_feed();
        assert_eq!(buf.cursor_row(), 2);
        // The original first row should be gone; the visible top is row that was once row 3.
    }

    #[test]
    fn test_erase_display_clears_all() {
        let mut buf = ScreenBuffer::new(5, 5, 0);
        for r in 0..5 {
            for c in 0..5 {
                buf.grid[r][c] = Cell { ch: 'X', ..Default::default() };
            }
        }
        buf.erase_display();
        assert!(buf.render().chars().all(|c| c == '\n' || c == ' '));
    }

    #[test]
    fn test_erase_to_end_of_line() {
        let mut buf = ScreenBuffer::new(5, 10, 0);
        for c in 0..10 {
            buf.grid[2][c] = Cell { ch: 'X', ..Default::default() };
        }
        buf.cursor.row = 2;
        buf.cursor.col = 4;
        buf.erase_to_end_of_line();
        assert_eq!(buf.grid[2][3].ch, 'X');
        assert_eq!(buf.grid[2][5].ch, ' ');
    }

    #[test]
    fn test_cursor_position_1based_to_0based() {
        let mut buf = ScreenBuffer::new(24, 80, 0);
        buf.cursor_position(1, 1);
        assert_eq!(buf.cursor_row(), 0);
        assert_eq!(buf.cursor_col(), 0);
        buf.cursor_position(5, 10);
        assert_eq!(buf.cursor_row(), 4);
        assert_eq!(buf.cursor_col(), 9);
    }

    #[test]
    fn test_scrollback_fifo() {
        let mut buf = ScreenBuffer::new(3, 10, 5);
        // Fill buffer → trigger scrolls.
        for _ in 0..8 {
            buf.line_feed();
        }
        assert_eq!(buf.scrollback.len(), 5); // max_scrollback enforced
    }

    #[test]
    fn test_sgr_colors() {
        let mut buf = ScreenBuffer::new(5, 5, 0);
        buf.apply_sgr_fg(31); // red foreground
        assert_eq!(buf.default_fg, Color::Red);
        buf.apply_sgr_bg(42); // green background
        assert_eq!(buf.default_bg, Color::Green);
        buf.apply_sgr_reset();
        assert_eq!(buf.default_fg, Color::Default);
        assert_eq!(buf.default_bg, Color::Default);
    }

    #[test]
    fn test_cursor_up_past_home() {
        let mut buf = ScreenBuffer::new(5, 5, 0);
        buf.cursor.row = 3;
        buf.cursor_up(10);
        assert_eq!(buf.cursor_row(), 0); // saturates at 0
    }

    #[test]
    fn test_cursor_down_past_bottom() {
        let mut buf = ScreenBuffer::new(5, 5, 0);
        buf.cursor.row = 3;
        buf.cursor_down(10);
        assert_eq!(buf.cursor_row(), 4); // saturates at rows-1
    }
}
