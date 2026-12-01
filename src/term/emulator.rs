//! The terminal emulator, over `alacritty_terminal`.
//!
//! All use of that crate stays in this file. Its API changes between minor
//! versions, and a later move to another emulator must touch one file only.
//!
//! The input is text that `term::decode` has already made from the stream.
//! xterm.js dropped bytes that are not UTF-8, so the app decodes CP437 itself;
//! the emulator then gets only characters.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use alacritty_terminal::Term;

/// A colour as the renderer must paint it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermColor {
    /// The theme's foreground or background, whichever the slot is.
    Default,
    /// A palette entry: 0-15 are the theme's 16 colours.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: TermColor,
    pub bg: TermColor,
    pub bold: bool,
    pub inverse: bool,
    pub underline: bool,
}

/// Collects what the terminal wants to send back to the server.
#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<u8>>>);

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        // Answers to DA and DSR queries. xterm.js sent these through onData,
        // so the server got them, and some programs wait for them.
        if let Event::PtyWrite(text) = event {
            self.0.lock().unwrap().extend_from_slice(text.as_bytes());
        }
    }
}

pub struct Emulator {
    term: Term<Replies>,
    parser: Processor,
    replies: Replies,
}

impl Emulator {
    pub fn new(cols: usize, rows: usize) -> Self {
        let replies = Replies::default();
        // No scrollback: rows index straight into the screen, as they did
        // with xterm.js, and a NetHack screen has nothing to scroll back to.
        let config = Config {
            scrolling_history: 0,
            ..Config::default()
        };
        let term = Term::new(
            config,
            &TermSize::new(cols.max(1), rows.max(1)),
            replies.clone(),
        );
        Emulator {
            term,
            parser: Processor::new(),
            replies,
        }
    }

    /// Feeds decoded text. The terminal state is current when this returns,
    /// so the cursor can be read at once.
    pub fn write(&mut self, text: &str) {
        self.parser.advance(&mut self.term, text.as_bytes());
    }

    /// Bytes the terminal must send to the server, taken once.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.replies.0.lock().unwrap())
    }

    /// The character in a cell. A blank cell, the spacer after a wide
    /// character, and a cell outside the screen all read as a space.
    pub fn read_cell(&self, col: usize, row: usize) -> char {
        match self.cell(col, row) {
            Some(cell) if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) => cell.c,
            _ => ' ',
        }
    }

    /// How to paint a cell. Bold on base colours 0-7 gives colours 8-15:
    /// NetHack makes its bright colours that way, and xterm.js drew them so.
    pub fn style(&self, col: usize, row: usize) -> CellStyle {
        let Some(cell) = self.cell(col, row) else {
            return CellStyle {
                fg: TermColor::Default,
                bg: TermColor::Default,
                bold: false,
                inverse: false,
                underline: false,
            };
        };
        let bold = cell.flags.contains(Flags::BOLD);
        let fg = match color(cell.fg) {
            TermColor::Indexed(n) if bold && n < 8 => TermColor::Indexed(n + 8),
            other => other,
        };
        CellStyle {
            fg,
            bg: color(cell.bg),
            bold,
            inverse: cell.flags.contains(Flags::INVERSE),
            underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
        }
    }

    /// The cursor as (col, row), 0-based.
    pub fn cursor(&self) -> (usize, usize) {
        let point = self.term.grid().cursor.point;
        (point.column.0, point.line.0.max(0) as usize)
    }

    /// False after `ESC [ ? 25 l` (DECTCEM off).
    pub fn cursor_visible(&self) -> bool {
        self.term.mode().contains(TermMode::SHOW_CURSOR)
    }

    /// (cols, rows).
    pub fn size(&self) -> (usize, usize) {
        let grid = self.term.grid();
        (grid.columns(), grid.screen_lines())
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.term.resize(TermSize::new(cols.max(1), rows.max(1)));
    }

    /// DECCKM. Arrow keys send `ESC O A` instead of `ESC [ A` while it is on.
    pub fn app_cursor(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    fn cell(&self, col: usize, row: usize) -> Option<&alacritty_terminal::term::cell::Cell> {
        let (cols, rows) = self.size();
        (col < cols && row < rows).then(|| &self.term.grid()[Line(row as i32)][Column(col)])
    }
}

// The overlay code was written against xterm.js, which addresses cells as
// (row, col) and has no cell past the edge.
impl crate::overlay::TerminalPort for Emulator {
    fn write(&mut self, text: &str) {
        Emulator::write(self, text);
    }

    fn cursor(&self) -> (usize, usize) {
        let (col, row) = Emulator::cursor(self);
        (row, col)
    }

    fn size(&self) -> (usize, usize) {
        let (cols, rows) = Emulator::size(self);
        (rows, cols)
    }

    fn read_cell(&self, row: usize, col: usize) -> Option<char> {
        self.cell(col, row).map(|_| Emulator::read_cell(self, col, row))
    }
}

fn color(color: Color) -> TermColor {
    match color {
        Color::Spec(rgb) => TermColor::Rgb(rgb.r, rgb.g, rgb.b),
        Color::Indexed(n) => TermColor::Indexed(n),
        Color::Named(named) => match named as usize {
            n @ 0..=15 => TermColor::Indexed(n as u8),
            // The dim colours sit in the same order as the base ones. This
            // app has no dim palette, so draw the base colour.
            n if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&n) => {
                TermColor::Indexed((n - NamedColor::DimBlack as usize) as u8)
            }
            _ => TermColor::Default,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::TerminalPort;

    #[test]
    fn the_player_sees_rows_first_and_nothing_off_screen() {
        // The player addresses cells as (row, col) and needs `None` past the
        // edge, where the emulator itself reads a space.
        let mut emu = Emulator::new(4, 2);
        TerminalPort::write(&mut emu, "\x1b[2;3H@");
        assert_eq!(TerminalPort::read_cell(&emu, 1, 2), Some('@'));
        assert_eq!(TerminalPort::read_cell(&emu, 0, 0), Some(' '));
        assert_eq!(TerminalPort::read_cell(&emu, 2, 0), None);
        assert_eq!(TerminalPort::read_cell(&emu, 0, 4), None);
        assert_eq!(TerminalPort::cursor(&emu), (1, 3));
        assert_eq!(TerminalPort::size(&emu), (2, 4));
    }

    fn row_text(emu: &Emulator, row: usize) -> String {
        (0..emu.size().0).map(|c| emu.read_cell(c, row)).collect()
    }

    #[test]
    fn decoded_cp437_wall_lands_in_its_cell() {
        // `decode` turns IBMgraphics 0xCD into U+2550. The emulator gets text,
        // not bytes, so the wall must come out as the same character.
        let mut emu = Emulator::new(10, 3);
        emu.write(&crate::term::decode::decode_stream(b"\xcd"));
        assert_eq!(emu.read_cell(0, 0), '═');
        assert_eq!(emu.cursor(), (1, 0));
    }

    #[test]
    fn dec_line_drawing_maps_to_box_characters() {
        // DECgraphics servers send `ESC ( 0` and plain letters for walls.
        let mut emu = Emulator::new(10, 3);
        emu.write("\x1b(0qx\x1b(Bq");
        assert_eq!(row_text(&emu, 0).trim_end(), "─│q");
    }

    #[test]
    fn a_cursor_address_moves_the_cursor() {
        let mut emu = Emulator::new(80, 24);
        emu.write("\x1b[5;10H");
        // CUP is 1-based; the cursor is 0-based (col, row).
        assert_eq!(emu.cursor(), (9, 4));
        emu.write("@");
        assert_eq!(emu.read_cell(9, 4), '@');
    }

    #[test]
    fn an_untouched_cell_reads_as_a_space() {
        let emu = Emulator::new(10, 3);
        assert_eq!(emu.read_cell(5, 2), ' ');
        assert_eq!(
            emu.read_cell(99, 99),
            ' ',
            "out of range is blank, not a panic"
        );
    }

    #[test]
    fn erase_display_blanks_the_screen() {
        let mut emu = Emulator::new(10, 3);
        emu.write("abc\r\ndef");
        emu.write("\x1b[2J");
        assert_eq!(row_text(&emu, 0).trim_end(), "");
        assert_eq!(row_text(&emu, 1).trim_end(), "");
    }

    #[test]
    fn the_alternate_screen_keeps_the_main_screen() {
        // dgamelaunch and NetHack both switch screens. Leaving NetHack must
        // bring back what was there before.
        let mut emu = Emulator::new(10, 3);
        emu.write("main");
        emu.write("\x1b[?1049h");
        assert_eq!(
            row_text(&emu, 0).trim_end(),
            "",
            "the alternate screen starts blank"
        );
        emu.write("\x1b[Halt");
        assert_eq!(row_text(&emu, 0).trim_end(), "alt");
        emu.write("\x1b[?1049l");
        assert_eq!(row_text(&emu, 0).trim_end(), "main");
    }

    #[test]
    fn resize_shrinks_the_grid() {
        let mut emu = Emulator::new(80, 24);
        emu.resize(40, 10);
        assert_eq!(emu.size(), (40, 10));
        emu.write("\x1b[24;80H");
        assert_eq!(
            emu.cursor(),
            (39, 9),
            "the cursor stays inside the new size"
        );
    }

    #[test]
    fn a_cursor_position_query_queues_a_reply() {
        // xterm.js answered DSR through onData, so the server got a reply.
        // Some programs wait for it.
        let mut emu = Emulator::new(80, 24);
        emu.write("\x1b[3;7H\x1b[6n");
        assert_eq!(emu.take_replies(), b"\x1b[3;7R");
        assert_eq!(emu.take_replies(), b"", "a reply is sent once");
    }

    #[test]
    fn there_is_no_scrollback() {
        // Rows index straight into the screen. A line scrolled off the top
        // is gone, as with xterm.js at scrollback 0.
        let mut emu = Emulator::new(5, 2);
        emu.write("one\r\ntwo\r\nthree");
        assert_eq!(row_text(&emu, 0).trim_end(), "two");
        assert_eq!(row_text(&emu, 1).trim_end(), "three");
    }

    #[test]
    fn bold_base_colours_draw_bright() {
        // NetHack makes bright colours with bold plus a base colour. xterm.js
        // drew those bright, so the native renderer must too.
        let mut emu = Emulator::new(10, 1);
        emu.write("\x1b[1;31mR\x1b[0;31mr\x1b[1;91mB\x1b[0mx");
        assert_eq!(emu.style(0, 0).fg, TermColor::Indexed(9));
        assert!(emu.style(0, 0).bold);
        assert_eq!(emu.style(1, 0).fg, TermColor::Indexed(1));
        assert_eq!(emu.style(2, 0).fg, TermColor::Indexed(9));
        assert_eq!(emu.style(3, 0).fg, TermColor::Default);
        assert_eq!(emu.style(3, 0).bg, TermColor::Default);
    }

    #[test]
    fn inverse_and_background_are_reported() {
        let mut emu = Emulator::new(10, 1);
        emu.write("\x1b[7;44mX\x1b[4;38;2;1;2;3mY");
        let x = emu.style(0, 0);
        assert!(x.inverse);
        assert_eq!(x.bg, TermColor::Indexed(4));
        let y = emu.style(1, 0);
        assert!(y.underline);
        assert_eq!(y.fg, TermColor::Rgb(1, 2, 3));
    }

    #[test]
    fn application_cursor_mode_is_tracked() {
        // Arrow keys must send `ESC O A` in this mode, so the key encoder
        // needs to know.
        let mut emu = Emulator::new(10, 1);
        assert!(!emu.app_cursor());
        emu.write("\x1b[?1h");
        assert!(emu.app_cursor());
        emu.write("\x1b[?1l");
        assert!(!emu.app_cursor());
    }

    #[test]
    fn the_cursor_can_be_hidden() {
        let mut emu = Emulator::new(10, 1);
        assert!(emu.cursor_visible());
        emu.write("\x1b[?25l");
        assert!(!emu.cursor_visible());
    }

    #[test]
    fn the_spacer_after_a_wide_character_reads_as_a_space() {
        let mut emu = Emulator::new(10, 1);
        emu.write("字a");
        assert_eq!(emu.read_cell(0, 0), '字');
        assert_eq!(emu.read_cell(1, 0), ' ');
        assert_eq!(emu.read_cell(2, 0), 'a');
    }
}
