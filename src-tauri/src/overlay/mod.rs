//! The tile overlay: which cells show a tile, and how to draw them.

pub mod grid;
pub mod paint;
pub mod player;

/// The part of a terminal emulator the overlay needs.
///
/// Synchronous on purpose: the player must read the cursor at the exact point
/// in the stream where a glyph starts, and an emulator in this process has
/// processed a write by the time `write` returns.
pub trait TerminalPort {
    /// Processes `text`. Text, not bytes: the stream is decoded before it
    /// gets here, because a terminal's UTF-8 decoder throws away the CP437
    /// bytes `IBMgraphics` sends. See [`crate::term::decode`].
    fn write(&mut self, text: &str);
    /// The cursor as (row, col) in viewport coordinates.
    fn cursor(&self) -> (usize, usize);
    /// The screen as (rows, cols).
    fn size(&self) -> (usize, usize);
    /// The character in a cell, or `None` when the cell is off the screen. An
    /// untouched cell reads as a space, so that NetHack writing a space
    /// compares equal to it.
    fn read_cell(&self, row: usize, col: usize) -> Option<char>;
}
