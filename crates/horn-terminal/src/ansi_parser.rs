//! AnsiParser — wraps `vte::Parser` and implements `vte::Perform`.
//!
//! All CSI actions are delegated to methods on the owned `ScreenBuffer`.
//!
//! ## vte 0.15 API notes
//! - `Params` has **no lifetime parameter** (unlike 0.13 which had `Params<'a>`).
//!   Each row is a `&[u16]`; each param in a row is `u16`.
//! - `Parser::new()` uses default OSC raw buffer size of **1024**.
//! - `advance(&mut self, performer: &mut P, bytes)` — the Perform trait impl can
//!   directly mutate `self.screen` through `&mut self`, avoiding borrow issues.

use vte::{Params, Perform, Parser};

use crate::screen::ScreenBuffer;

/// High-level parser: owns a `vte::Parser` state machine + a `ScreenBuffer`.
///
/// Public entry point: [`AnsiParser::feed(&mut self, bytes)`].
pub struct AnsiParser {
    /// The vte state machine (no_std-capable). Stored as `Option` so we can
    /// temporarily `take()` it for `advance()`, avoiding double-mutable-borrow
    /// conflicts with the `Perform` trait impl.
    parser: Option<Parser<1024>>,
    /// Target screen buffer that Perform methods mutate.
    screen: ScreenBuffer,
}

// ================================================================
// Perform trait implementation — the heart of the parser
// ================================================================

impl Perform for AnsiParser {
    // Print (U+0020..=U+007E) and other single-byte printable chars.
    fn print(&mut self, ch: char) {
        self.screen.write_char(ch);
    }

    // C0 / C1 control characters.
    fn execute(&mut self, byte: u8) {
        match byte {
            0x0A => self.screen.line_feed(),          // LF (\n)
            0x0D => self.screen.carriage_return(),     // CR (\r)
            _ => {}                                     // ignore others (BEL=0x07 etc.)
        }
    }

    // CSI — Control Sequence Introducer sequences: \x1b [ … <final-byte>
    /// Dispatch CSI commands.
    ///
    /// `params` holds the numeric parameters (§ 5.4.1 in ECMA-48).
    /// In vte 0.15, `Params` is just `Params` (no lifetime), with each row as `&[u16]`.
    /// `action` is the final byte (e.g. 'A' for CUU, 'J' for ED, etc.).
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        // Collect params into a Vec<u32>: one value per top-level (semicolon
        // separated) CSI parameter, taking the first sub-value of each
        // (colon-separated sub-params are rare in practice for the sequences
        // we handle here).
        let p: Vec<u32> = params
            .iter()
            .map(|row| row.first().copied().unwrap_or(0) as u32)
            .collect();

        // Default parameter value for missing CSI params is 1 (per VT100 spec).
        let param = |idx: usize, default: u32| -> u32 {
            p.get(idx).copied().unwrap_or(default)
        };

        match action {
            // ---- Cursor movement (CSI Ps A/B/C/D) ----
            'A' => {
                // CUU — Cursor Up.  CSI n A
                let n = param(0, 1) as usize;
                self.screen.cursor_up(n);
            }
            'B' | 'e' => {
                // CUD / VPR — Cursor Down.  CSI n B (or CSI n e)
                let n = param(0, 1) as usize;
                self.screen.cursor_down(n);
            }
            'C' | 'a' => {
                // CUF — Cursor Forward.  CSI n C (or CSI n a for HPR)
                let n = param(0, 1) as usize;
                self.screen.cursor_forward(n);
            }
            'D' => {
                // CUB — Cursor Back.  CSI n D
                let n = param(0, 1) as usize;
                self.screen.cursor_back(n);
            }

            // ---- Cursor positioning ----
            'f' | 'H' => {
                // HVP / CUP — Cursor Position.  CSI row ; col H
                // ANSI is 1-based; screen::cursor_position handles 1→0 conversion.
                let row = param(0, 1) as usize;
                let col = param(1, 1) as usize;
                self.screen.cursor_position(row, col);
            }

            // ---- Erase in display ----
            'J' => {
                // ED — Erase in Display
                match param(0, 0) as u32 {
                    0 => self.screen.erase_from_cursor_to_end(),   // DS
                    1 => {}                                        // ES: erase from start to cursor (not common)
                    2 => self.screen.erase_display(),               // ED full
                    _ => {}
                }
            }

            // ---- Erase in line ----
            'K' => {
                // EL — Erase in Line
                match param(0, 0) as u32 {
                    0 => self.screen.erase_to_end_of_line(),       // EL right
                    1 => self.screen.erase_to_cursor_of_line(),    // EL left
                    2 => self.screen.erase_entire_line(),           // EL all
                    _ => {}
                }
            }

            // ---- SGR (Select Graphic Rendition) ----
            'm' => {
                if p.is_empty() {
                    // ESC[m with no params → reset.
                    self.screen.apply_sgr_reset();
                } else {
                    let mut i = 0;
                    while i < p.len() {
                        let code = p[i];
                        match code {
                            0 => self.screen.apply_sgr_reset(),
                            1 => self.screen.set_bold(true),
                            22 => self.screen.set_bold(false),
                            4 => self.screen.set_underline(true),
                            24 => self.screen.set_underline(false),
                            7 => self.screen.set_reverse(true),
                            27 => self.screen.set_reverse(false),
                            30..=37 => self.screen.apply_sgr_fg(code),
                            40..=47 => self.screen.apply_sgr_bg(code),
                            // Bright colours (90-97 fg, 100-107 bg)
                            90..=97 => self.screen.apply_sgr_fg(code),
                            100..=107 => self.screen.apply_sgr_bg(code),
                            39 => self.screen.apply_sgr_fg_default(),
                            49 => self.screen.apply_sgr_bg_default(),
                            // Extended colour: 38;5;N / 48;5;N (256-indexed),
                            // 38;2;r;g;b / 48;2;r;g;b (24-bit truecolor).
                            38 | 48 => {
                                let mode = p.get(i + 1).copied();
                                match mode {
                                    Some(5) => {
                                        if let Some(&idx) = p.get(i + 2) {
                                            let idx = idx as u8;
                                            if code == 38 {
                                                self.screen.apply_sgr_fg_indexed(idx);
                                            } else {
                                                self.screen.apply_sgr_bg_indexed(idx);
                                            }
                                            i += 2;
                                        }
                                    }
                                    Some(2) => {
                                        if let (Some(&r), Some(&g), Some(&b)) =
                                            (p.get(i + 2), p.get(i + 3), p.get(i + 4))
                                        {
                                            let (r, g, b) = (r as u8, g as u8, b as u8);
                                            if code == 38 {
                                                self.screen.apply_sgr_fg_rgb(r, g, b);
                                            } else {
                                                self.screen.apply_sgr_bg_rgb(r, g, b);
                                            }
                                            i += 4;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            _ => {} // skip unsupported SGR codes (italic, blink, strike…)
                        }
                        i += 1;
                    }
                }
            }

            // ---- DECSCUSR — Set Cursor Style.  CSI Ps SP q ----
            'q' if intermediates == [b' '] => {
                self.screen.set_cursor_style(param(0, 1));
            }

            // ---- DECSET / DECRST — private mode set/reset.  CSI ? Pm h|l ----
            'h' | 'l' if intermediates == [b'?'] => {
                let enable = action == 'h';
                for &code in p.iter() {
                    match code {
                        47 | 1047 | 1049 => {
                            if enable {
                                self.screen.enter_alternate_screen();
                            } else {
                                self.screen.exit_alternate_screen();
                            }
                        }
                        2004 => self.screen.set_bracketed_paste(enable),
                        1000 | 1002 | 1003 => {
                            self.screen.set_mouse_report_mode(if enable {
                                crate::screen::MouseReportMode::Normal
                            } else {
                                crate::screen::MouseReportMode::None
                            });
                        }
                        1006 => {
                            self.screen.set_mouse_report_mode(if enable {
                                crate::screen::MouseReportMode::Sgr
                            } else {
                                crate::screen::MouseReportMode::None
                            });
                        }
                        _ => {} // ignore unsupported private modes
                    }
                }
            }

            _ => {
                // Ignore any CSI command we don't recognise yet.
            }
        }
    }

    // ---- The following Perform methods have default no-op bodies in vte; ----
    // ---- we leave them unimplemented and rely on the defaults.              ----

    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {
        // DCS — Device Control String (skip for now)
    }

    fn put(&mut self, _byte: u8) {
        // Part of a DCS string.
    }

    fn unhook(&mut self) {
        // DCS terminated.
    }

    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {
        // Operating System Command (window title, icon name…) — skip.
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, _byte: u8) {
        // Escape sequences like ESC c (RI), ESC [?h (DECSET). Skip for now.
    }

    fn terminated(&self) -> bool {
        false
    }
}

// ================================================================
// AnsiParser public API
// ================================================================

impl AnsiParser {
    /// Create a new parser targeting the given screen dimensions.
    pub fn new(rows: usize, cols: usize) -> Self {
        let max_scrollback = 5000; // default scrollback limit per TRD §4.4
        AnsiParser {
            parser: Some(Parser::new()),
            screen: ScreenBuffer::new(rows, cols, max_scrollback),
        }
    }

    /// Public entry point — feed raw bytes into the parser.
    ///
    /// This is the method called by the transport layer whenever new terminal
    /// output arrives (SSH data, ConPTY output, serial reads).
    pub fn feed(&mut self, bytes: &[u8]) {
        let next_parser = Parser::<1024>::new();
        // Swap out the real parser temporarily; `advance` borrows it mutably.
        let prev = std::mem::replace(&mut self.parser, Some(next_parser));
        if let Some(mut p) = prev {
            p.advance(self, bytes);
            self.parser = Some(p);
        }
    }

    /// Access the underlying screen buffer (read-only for renderer / inspection).
    pub fn screen(&self) -> &ScreenBuffer {
        &self.screen
    }

    /// Mutable access (for advanced operations like resize).
    pub fn screen_mut(&mut self) -> &mut ScreenBuffer {
        &mut self.screen
    }

    /// Returns a human-readable snapshot of the current visible screen.
    pub fn render(&self) -> String {
        self.screen.render()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // Test 1: plain text write — cursor moves forward, cells filled
    // ------------------------------------------------------------------
    #[test]
    fn test_plain_text_write() {
        let mut parser = AnsiParser::new(5, 20);
        parser.feed(b"Hello");

        let buf = parser.screen();
        assert_eq!(buf.cursor_row(), 0);
        assert_eq!(buf.cursor_col(), 5); // "Hello" → col moves from 0 to 5
        assert_eq!(buf.grid[0][0].ch, 'H');
        assert_eq!(buf.grid[0][1].ch, 'e');
        assert_eq!(buf.grid[0][2].ch, 'l');
        assert_eq!(buf.grid[0][3].ch, 'l');
        assert_eq!(buf.grid[0][4].ch, 'o');
    }

    // ------------------------------------------------------------------
    // Test 2: LF and CR — line feed + carriage return
    // ------------------------------------------------------------------
    #[test]
    fn test_lf_and_cr() {
        let mut parser = AnsiParser::new(5, 20);
        parser.feed(b"Hello\r\nWorld");

        let buf = parser.screen();
        assert_eq!(buf.cursor_row(), 1); // \r → col=0, then \n → row+1
        assert_eq!(buf.cursor_col(), 5);
        assert_eq!(buf.grid[0][0].ch, 'H');
        assert_eq!(buf.grid[0][4].ch, 'o');
        assert_eq!(buf.grid[1][0].ch, 'W');
        assert_eq!(buf.grid[1][4].ch, 'd');
    }

    // ------------------------------------------------------------------
    // Test 3: CSI ED (erase display) — clears the entire screen
    // ------------------------------------------------------------------
    #[test]
    fn test_erase_display() {
        let mut parser = AnsiParser::new(5, 20);
        // Write something first.
        parser.feed(b"ABCDEFGH");
        assert_eq!(parser.screen().grid[0][3].ch, 'D');

        // Clear entire display.
        parser.feed(b"\x1b[2J");
        let buf = parser.screen();
        for r in 0..5 {
            for c in 0..20 {
                assert_eq!(buf.grid[r][c].ch, ' ', "row {} col {} not space after ED", r, c);
            }
        }
        // Cursor should have been reset to home by ED mode 2.
        assert_eq!(buf.cursor_row(), 0);
        assert_eq!(buf.cursor_col(), 0);
    }

    // ------------------------------------------------------------------
    // Test 4: CUP (absolute cursor positioning) — 1-based ANSI → 0-based
    // ------------------------------------------------------------------
    #[test]
    fn test_cursor_positioning() {
        let mut parser = AnsiParser::new(24, 80);

        // Default is row=1, col=1 (ANSI). Should map to (0, 0).
        parser.feed(b"\x1b[H");
        assert_eq!(parser.screen().cursor_row(), 0);
        assert_eq!(parser.screen().cursor_col(), 0);

        // Explicit position: row 5, col 10.
        parser.feed(b"\x1b[5;10H");
        assert_eq!(parser.screen().cursor_row(), 4); // 5 - 1 = 4
        assert_eq!(parser.screen().cursor_col(), 9); // 10 - 1 = 9

        // Write something at the new position.
        parser.feed(b"X");
        assert_eq!(parser.screen().grid[4][9].ch, 'X');
    }

    // ------------------------------------------------------------------
    // Test 5: SGR colour sequences — foreground and background
    // ------------------------------------------------------------------
    #[test]
    fn test_sgr_colours() {
        let mut parser = AnsiParser::new(5, 20);

        // Set red foreground.
        parser.feed(b"\x1b[31m");
        assert_eq!(parser.screen().default_fg, crate::Color::Red);

        // Write with that colour.
        parser.feed(b"R");
        assert_eq!(parser.screen().grid[0][0].fg, crate::Color::Red);

        // Set green background.
        parser.feed(b"\x1b[42m");
        assert_eq!(parser.screen().default_bg, crate::Color::Green);

        // Write with both fg and bg applied.
        parser.feed(b"G");
        let cell = parser.screen().grid[0][1];
        assert_eq!(cell.fg, crate::Color::Red);
        assert_eq!(cell.bg, crate::Color::Green);

        // Reset all attributes.
        parser.feed(b"\x1b[0m");
        assert_eq!(parser.screen().default_fg, crate::Color::Default);
        assert_eq!(parser.screen().default_bg, crate::Color::Default);
    }

    // ------------------------------------------------------------------
    // Test 6: auto-wrap at line end
    // ------------------------------------------------------------------
    #[test]
    fn test_auto_wrap() {
        let mut parser = AnsiParser::new(3, 5); // 5-col rows

        // Write exactly 5 chars to fill the first row.
        parser.feed(b"ABCDE");
        assert_eq!(parser.screen().cursor_col(), 5); // past edge after writing 'E'

        // Next char should auto-wrap to start of next line (row 1, col 0).
        parser.feed(b"F");
        let buf = parser.screen();
        assert_eq!(buf.cursor_row(), 1);
        assert_eq!(buf.cursor_col(), 1);
        assert_eq!(buf.grid[0][4].ch, 'E'); // last char of first row
        assert_eq!(buf.grid[1][0].ch, 'F'); // wrapped to next line

        // Fill second row too.
        parser.feed(b"GHIJ");
        parser.feed(b"K"); // should wrap to row 2
        let buf = parser.screen();
        assert_eq!(buf.cursor_row(), 2);
        assert_eq!(buf.cursor_col(), 1);
        assert_eq!(buf.grid[1][4].ch, 'J');
    }

    // ------------------------------------------------------------------
    // Test 7: Cursor movement CSI sequences (CUU, CUD, CUF, CUB)
    // ------------------------------------------------------------------
    #[test]
    fn test_cursor_movement() {
        let mut parser = AnsiParser::new(10, 10);

        // Move down 3 lines.
        parser.feed(b"\x1b[3B");
        assert_eq!(parser.screen().cursor_row(), 3);

        // Move up 2 lines.
        parser.feed(b"\x1b[2A");
        assert_eq!(parser.screen().cursor_row(), 1);

        // Move right 5 columns.
        parser.feed(b"\x1b[5C");
        assert_eq!(parser.screen().cursor_col(), 5);

        // Move left 3 columns.
        parser.feed(b"\x1b[3D");
        assert_eq!(parser.screen().cursor_col(), 2);
    }

    // ------------------------------------------------------------------
    // Test 8: EL (erase in line) sequences
    // ------------------------------------------------------------------
    #[test]
    fn test_erase_in_line() {
        let mut parser = AnsiParser::new(5, 10);

        // Fill a row with X's.
        for c in 0..10 {
            parser.screen_mut().grid[2][c] = crate::Cell { ch: 'X', ..Default::default() };
        }
        parser.feed(b"\x1b[3;5H"); // cursor to row 3, col 5 (1-based) → (2,4) 0-based

        // EL mode 0: erase from cursor to end of line.
        parser.feed(b"\x1b[K");
        assert_eq!(parser.screen().grid[2][3].ch, 'X');
        assert_eq!(parser.screen().grid[2][5].ch, ' '); // erased

        // EL mode 1: erase from start of line to cursor.
        parser.feed(b"\x1b[3;7H"); // (2,6)
        parser.feed(b"\x1b[1K");
        assert_eq!(parser.screen().grid[2][4].ch, ' ');
        // col 8 was already erased by the prior EL-mode-0 command (cols 4..9),
        // so it stays blank here too — EL mode 1 only touches cols 0..=6.
        assert_eq!(parser.screen().grid[2][8].ch, ' ');

        // EL mode 2: erase entire line.
        parser.feed(b"\x1b[3;5H");
        parser.feed(b"\x1b[2K");
        for c in 0..10 {
            assert_eq!(parser.screen().grid[2][c].ch, ' ');
        }
    }

    // ------------------------------------------------------------------
    // Test 9: 256-colour indexed and 24-bit truecolor SGR
    // ------------------------------------------------------------------
    #[test]
    fn test_sgr_256_and_truecolor() {
        let mut parser = AnsiParser::new(5, 20);

        // 256-indexed foreground (orange-ish, idx 208).
        parser.feed(b"\x1b[38;5;208m");
        assert_eq!(parser.screen().default_fg, crate::Color::Indexed(208));
        parser.feed(b"X");
        assert_eq!(parser.screen().grid[0][0].fg, crate::Color::Indexed(208));

        // 24-bit truecolor background.
        parser.feed(b"\x1b[48;2;10;20;30m");
        assert_eq!(parser.screen().default_bg, crate::Color::Rgb(10, 20, 30));
        parser.feed(b"Y");
        assert_eq!(parser.screen().grid[0][1].bg, crate::Color::Rgb(10, 20, 30));

        // Reset and default fg/bg (39/49).
        parser.feed(b"\x1b[0m\x1b[39m\x1b[49m");
        assert_eq!(parser.screen().default_fg, crate::Color::Default);
        assert_eq!(parser.screen().default_bg, crate::Color::Default);
    }

    // ------------------------------------------------------------------
    // Test 10: bold / underline / reverse attributes
    // ------------------------------------------------------------------
    #[test]
    fn test_sgr_text_attributes() {
        let mut parser = AnsiParser::new(5, 20);
        parser.feed(b"\x1b[1;4;7mZ");
        let cell = parser.screen().grid[0][0];
        assert!(cell.bold);
        assert!(cell.underline);
        assert!(cell.reverse);

        parser.feed(b"\x1b[22;24;27mZ");
        let cell = parser.screen().grid[0][1];
        assert!(!cell.bold);
        assert!(!cell.underline);
        assert!(!cell.reverse);
    }

    // ------------------------------------------------------------------
    // Test 11: alternate screen buffer (DECSET 1049)
    // ------------------------------------------------------------------
    #[test]
    fn test_alternate_screen_buffer() {
        let mut parser = AnsiParser::new(5, 20);
        parser.feed(b"primary text");
        assert!(!parser.screen().is_alternate_screen());

        // Enter alt screen: should start blank, cursor reset.
        parser.feed(b"\x1b[?1049h");
        assert!(parser.screen().is_alternate_screen());
        assert_eq!(parser.screen().grid[0][0].ch, ' ');
        assert_eq!(parser.screen().cursor_col(), 0);

        parser.feed(b"alt text");
        assert_eq!(parser.screen().grid[0][0].ch, 'a');

        // Exit: primary content + cursor restored, alt text gone.
        parser.feed(b"\x1b[?1049l");
        assert!(!parser.screen().is_alternate_screen());
        assert_eq!(parser.screen().grid[0][0].ch, 'p');
        assert_eq!(parser.screen().cursor_col(), 12); // after "primary text"
    }

    // ------------------------------------------------------------------
    // Test 12: bracketed paste mode + mouse reporting mode toggles
    // ------------------------------------------------------------------
    #[test]
    fn test_bracketed_paste_and_mouse_modes() {
        let mut parser = AnsiParser::new(5, 20);
        assert!(!parser.screen().bracketed_paste);
        parser.feed(b"\x1b[?2004h");
        assert!(parser.screen().bracketed_paste);
        parser.feed(b"\x1b[?2004l");
        assert!(!parser.screen().bracketed_paste);

        assert_eq!(parser.screen().mouse_report_mode, crate::MouseReportMode::None);
        parser.feed(b"\x1b[?1000h");
        assert_eq!(parser.screen().mouse_report_mode, crate::MouseReportMode::Normal);
        parser.feed(b"\x1b[?1006h");
        assert_eq!(parser.screen().mouse_report_mode, crate::MouseReportMode::Sgr);
        parser.feed(b"\x1b[?1006l");
        assert_eq!(parser.screen().mouse_report_mode, crate::MouseReportMode::None);
    }

    // ------------------------------------------------------------------
    // Test 13: DECSCUSR cursor style
    // ------------------------------------------------------------------
    #[test]
    fn test_decscusr_cursor_style() {
        let mut parser = AnsiParser::new(5, 20);
        assert_eq!(parser.screen().cursor_style, crate::CursorStyle::BlinkBlock);
        parser.feed(b"\x1b[6 q"); // steady bar
        assert_eq!(parser.screen().cursor_style, crate::CursorStyle::SteadyBar);
        parser.feed(b"\x1b[4 q"); // steady underline
        assert_eq!(parser.screen().cursor_style, crate::CursorStyle::SteadyUnderline);
    }

    // ------------------------------------------------------------------
    // Test 14: 256-colour palette resolution (basic / cube / grayscale)
    // ------------------------------------------------------------------
    #[test]
    fn test_indexed_to_rgb_palette() {
        use crate::indexed_to_rgb;
        // Basic 16: index 1 = Red.
        assert_eq!(indexed_to_rgb(1), (205, 49, 49));
        // Colour cube: index 16 = (0,0,0) corner of the cube.
        assert_eq!(indexed_to_rgb(16), (0, 0, 0));
        // Colour cube: index 231 = white corner (r=g=b=5 -> 255,255,255).
        assert_eq!(indexed_to_rgb(231), (255, 255, 255));
        // Grayscale ramp starts at 232 -> level 8.
        assert_eq!(indexed_to_rgb(232), (8, 8, 8));
        // Grayscale ramp ends at 255 -> level 238.
        assert_eq!(indexed_to_rgb(255), (238, 238, 238));
    }
}
