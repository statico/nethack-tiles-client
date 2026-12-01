//! Tracks which terminal cells show a tile now.
//!
//! The tricky part of a tile overlay is knowing when a tile becomes *stale*.
//! NetHack redraws the map incrementally, and message lines, menus and full
//! screen clears all paint over map cells without telling us to remove
//! anything.
//!
//! Two independent signals retire a tile, because neither is sufficient alone:
//!
//! - [`TileGrid::damage`], the primary one. The caller knows which cells each
//!   write landed on, and a cell written by anything other than a map glyph is
//!   no longer showing that glyph. This is the only thing that catches an
//!   overwrite with the *same* character -- an unlit map cell and the gap
//!   between two words of a menu are both a space.
//! - the recorded character, as a backstop. A tile also goes if its cell no
//!   longer holds the character NetHack drew there, which covers anything that
//!   moves content around behind our back, such as a scroll or a resize.
//!
//! Do not drop a tile because its cell is blank. `S_stone` is drawn as a space
//! and players want to see it; see `CLAUDE.md`.

use std::collections::BTreeMap;

/// One tile on screen.
///
/// Generic in the flag type: the grid is a pure data structure and has no
/// business knowing how NetHack's `MG_*` bitmask is decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileEntry<F> {
    pub row: usize,
    pub col: usize,
    pub tile: u32,
    pub flags: F,
    /// The character NetHack drew here, used to detect overwrites.
    pub ch: char,
}

#[derive(Debug, Clone)]
struct Pending<F> {
    row: usize,
    col: usize,
    tile: u32,
    flags: F,
}

#[derive(Debug, Clone)]
pub struct TileGrid<F> {
    tiles: BTreeMap<(usize, usize), TileEntry<F>>,
    /// Glyphs seen this frame whose character has not been read back yet.
    pending: Vec<Pending<F>>,
}

impl<F> Default for TileGrid<F> {
    fn default() -> Self {
        Self {
            tiles: BTreeMap::new(),
            pending: Vec::new(),
        }
    }
}

impl<F> TileGrid<F> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a glyph at a cell. The character is not known yet -- NetHack
    /// writes it just after the start-glyph escape code -- so this is held
    /// until [`Self::commit`].
    pub fn place(&mut self, row: usize, col: usize, tile: u32, flags: F) {
        self.pending.push(Pending {
            row,
            col,
            tile,
            flags,
        });
    }

    /// Reads back the characters for glyphs placed since the last call and
    /// commits them. `read_cell` gives `None` for a cell off the screen.
    ///
    /// Call once the terminal has processed the character that follows each
    /// start-glyph code. NetHack writes exactly one character between
    /// `AVTC_GLYPH_START` and `AVTC_GLYPH_END` (`tty_print_glyph` in
    /// `win/tty/wintty.c`), so by the next glyph the character is on screen.
    /// Reading it any later risks recording whatever was drawn *over* the cell
    /// instead, which would anchor the tile to the very thing that should have
    /// retired it.
    pub fn commit(&mut self, read_cell: impl Fn(usize, usize) -> Option<char>) {
        for Pending {
            row,
            col,
            tile,
            flags,
        } in self.pending.drain(..)
        {
            match read_cell(row, col) {
                // The terminal shrank out from under us.
                None => {
                    self.tiles.remove(&(row, col));
                }
                Some(ch) => {
                    let entry = TileEntry {
                        row,
                        col,
                        tile,
                        flags,
                        ch,
                    };
                    self.tiles.insert((row, col), entry);
                }
            }
        }
    }

    /// Retires the tile at a cell that something has written to.
    ///
    /// Also discards any glyph still waiting to be anchored there. A glyph is
    /// placed as soon as its start code arrives but anchored a little later,
    /// and without this a write that lands in between would be undone when the
    /// anchor finally resolved -- putting the tile back on top of whatever
    /// covered it.
    pub fn damage(&mut self, row: usize, col: usize) {
        self.tiles.remove(&(row, col));
        self.pending.retain(|p| p.row != row || p.col != col);
    }

    /// Drops every tile whose cell no longer holds the character it recorded.
    pub fn prune(&mut self, read_cell: impl Fn(usize, usize) -> Option<char>) {
        self.tiles
            .retain(|_, placed| read_cell(placed.row, placed.col) == Some(placed.ch));
    }

    /// [`Self::commit`] followed by [`Self::prune`]; the end-of-batch settle.
    pub fn resolve(&mut self, read_cell: impl Fn(usize, usize) -> Option<char>) {
        self.commit(&read_cell);
        self.prune(&read_cell);
    }

    /// Every tile on screen, in row then column order.
    pub fn entries(&self) -> impl Iterator<Item = &TileEntry<F>> {
        self.tiles.values()
    }

    pub fn get(&self, row: usize, col: usize) -> Option<&TileEntry<F>> {
        self.tiles.get(&(row, col))
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn clear(&mut self) {
        self.tiles.clear();
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These tests use plain numbers for flags to keep the fixtures readable.
    fn grid() -> TileGrid<u32> {
        TileGrid::new()
    }

    /// A fake terminal buffer: rows of text, read by (row, col).
    fn screen<'a>(rows: &'a [&'a str]) -> impl Fn(usize, usize) -> Option<char> + 'a {
        move |row, col| rows.get(row)?.chars().nth(col)
    }

    fn entry(row: usize, col: usize, tile: u32, flags: u32, ch: char) -> TileEntry<u32> {
        TileEntry {
            row,
            col,
            tile,
            flags,
            ch,
        }
    }

    #[test]
    fn starts_empty() {
        assert_eq!(grid().len(), 0);
        assert_eq!(grid().entries().count(), 0);
    }

    #[test]
    fn does_not_expose_a_tile_until_the_frame_is_resolved() {
        let mut grid = grid();
        grid.place(2, 3, 344, 0);
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn records_the_character_the_terminal_drew_for_the_glyph() {
        let mut grid = grid();
        grid.place(2, 3, 344, 16);
        grid.resolve(screen(&["", "", "   d"]));

        assert_eq!(grid.get(2, 3), Some(&entry(2, 3, 344, 16, 'd')));
    }

    #[test]
    fn drops_a_tile_once_its_cell_holds_a_different_character() {
        let mut grid = grid();
        grid.place(2, 3, 344, 0);
        grid.resolve(screen(&["", "", "   d"]));
        assert_eq!(grid.len(), 1);

        // A message line or menu paints over the map.
        grid.resolve(screen(&["", "", "   X"]));
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn keeps_a_tile_whose_cell_is_unchanged() {
        let mut grid = grid();
        grid.place(2, 3, 344, 0);
        grid.resolve(screen(&["", "", "   d"]));
        grid.resolve(screen(&["", "", "   d"]));

        assert_eq!(grid.get(2, 3).map(|e| e.tile), Some(344));
    }

    #[test]
    fn drops_every_tile_when_the_screen_is_cleared() {
        let mut grid = grid();
        grid.place(1, 0, 10, 0);
        grid.place(1, 1, 11, 0);
        grid.resolve(screen(&["", "@#"]));
        assert_eq!(grid.len(), 2);

        grid.resolve(screen(&["", "  "]));
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn replaces_the_tile_at_a_cell_that_gets_a_new_glyph() {
        let mut grid = grid();
        grid.place(1, 1, 10, 0);
        grid.resolve(screen(&["", " @"]));

        grid.place(1, 1, 99, 4);
        grid.resolve(screen(&["", " d"]));

        assert_eq!(grid.get(1, 1), Some(&entry(1, 1, 99, 4, 'd')));
        assert_eq!(grid.len(), 1);
    }

    #[test]
    fn drops_a_glyph_placed_outside_the_terminal_bounds() {
        let mut grid = grid();
        grid.place(99, 99, 5, 0);
        grid.resolve(screen(&["short"]));

        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn drops_tiles_that_fall_outside_the_terminal_after_a_resize() {
        let mut grid = grid();
        grid.place(3, 10, 7, 0);
        grid.resolve(screen(&["", "", "", "          #"]));
        assert_eq!(grid.len(), 1);

        // The terminal got narrower; that cell no longer exists.
        grid.resolve(screen(&["", "", "", "###"]));
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn reports_every_placed_tile_with_its_coordinates() {
        let mut grid = grid();
        grid.place(1, 0, 10, 0);
        grid.place(2, 4, 11, 8);
        grid.resolve(screen(&["", "#", "    d"]));

        let entries: Vec<_> = grid.entries().cloned().collect();
        assert_eq!(entries, [entry(1, 0, 10, 0, '#'), entry(2, 4, 11, 8, 'd')]);
    }

    #[test]
    fn forgets_everything_on_clear() {
        let mut grid = grid();
        grid.place(1, 1, 10, 0);
        grid.resolve(screen(&["", " @"]));
        grid.clear();

        assert_eq!(grid.len(), 0);
        // A pending glyph is discarded too, not brought back by the next
        // resolve.
        grid.place(1, 1, 10, 0);
        grid.clear();
        grid.resolve(screen(&["", " @"]));
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn drops_the_tile_in_a_cell_that_something_else_wrote_to() {
        let mut grid = grid();
        grid.place(1, 1, 10, 0);
        grid.resolve(screen(&["", " @"]));

        grid.damage(1, 1);

        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn leaves_neighbouring_tiles_alone_when_one_cell_is_written_to() {
        let mut grid = grid();
        grid.place(1, 0, 10, 0);
        grid.place(1, 1, 11, 0);
        grid.resolve(screen(&["", "@#"]));

        grid.damage(1, 1);

        assert_eq!(grid.len(), 1);
        assert_eq!(grid.get(1, 0).map(|e| e.tile), Some(10));
    }

    #[test]
    fn drops_a_tile_overwritten_by_the_same_character_it_already_held() {
        // The reason damage exists. An unlit map cell is drawn as a space, and
        // so is the gap between two words of a menu drawn on top of it, so
        // comparing characters can never tell the two apart -- the tile would
        // survive and be painted over the menu.
        let mut grid = grid();
        grid.place(1, 1, 2360, 0);
        grid.resolve(screen(&["", "  "]));
        assert_eq!(grid.len(), 1);

        grid.damage(1, 1);
        grid.resolve(screen(&["", "  "]));

        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn drops_a_glyph_that_is_written_over_before_it_is_anchored() {
        let mut grid = grid();
        grid.place(1, 1, 10, 0);
        grid.damage(1, 1);
        grid.resolve(screen(&["", " X"]));

        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn ignores_damage_to_a_cell_that_never_had_a_tile() {
        let mut grid = grid();
        grid.damage(4, 4);
        assert_eq!(grid.len(), 0);
    }

    #[test]
    fn survives_a_blank_cell_which_the_terminal_reports_as_a_space() {
        let mut grid = grid();
        grid.place(1, 1, 2360, 0);
        grid.resolve(screen(&["", "  "]));

        assert_eq!(grid.get(1, 1), Some(&entry(1, 1, 2360, 0, ' ')));
        grid.resolve(screen(&["", "  "]));
        assert_eq!(grid.len(), 1);
    }
}
