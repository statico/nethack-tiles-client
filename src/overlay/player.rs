//! Replays the demuxed stream into the terminal, placing tiles at the cells
//! NetHack meant them for and retiring them when something else takes those
//! cells over.
//!
//! The cursor is the crux. In `tty_print_glyph` NetHack moves the cursor with
//! `tty_curs` *before* it emits the start-glyph escape code, then writes the
//! character. So the target cell is wherever the cursor sits once every byte
//! before the escape code has been processed -- which means we must ask the
//! terminal, after it has caught up, rather than guess. This is why the
//! backend hands over an ordered stream instead of coordinates: it would
//! otherwise have to be a terminal emulator itself to know where the cursor
//! is.
//!
//! The same trick answers the harder question of which cells a *non*-map
//! write landed on. The backend never mixes printing and non-printing bytes in
//! one item, so a printing item occupies the cells running back from the
//! cursor, one per character. Any such cell that is not a glyph's own
//! character has been written to by a menu, a message or the launcher, and
//! can no longer be showing a tile.

use crate::demux::{StreamItem, TileEvent};
use crate::glyph::{GlyphFlags, NetHackVersion};
use crate::overlay::grid::TileGrid;
use crate::overlay::TerminalPort;
use crate::term::decode::decode_stream;

#[derive(Debug, Default)]
pub struct StreamPlayer {
    pub grid: TileGrid<GlyphFlags>,
    pending: String,
    /// True between a start-glyph and its end-glyph code.
    in_glyph: bool,
    /// Whether anything has happened since the last settle.
    dirty: bool,
    /// The NetHack window being drawn into, once one is announced.
    current_window: Option<i64>,
    /// The window glyphs arrive in, learned by watching where they land.
    map_window: Option<i64>,
}

impl StreamPlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes `items` to `term` and keeps [`Self::grid`] in step.
    ///
    /// `version` decodes the glyph flags; their bits mean different things on
    /// 3.6 and 5.0. `on_settled` runs once the terminal has caught up with a
    /// frame boundary or the end of the batch, after any glyphs are anchored:
    /// the moment to prune stale tiles and repaint.
    pub fn feed<P: TerminalPort>(
        &mut self,
        term: &mut P,
        items: &[StreamItem],
        version: NetHackVersion,
        mut on_settled: impl FnMut(&mut Self, &P),
    ) {
        if items.is_empty() {
            return;
        }

        for item in items {
            let event = match item {
                StreamItem::Text { bytes, prints } => {
                    let text = decode_stream(bytes);
                    self.dirty = true;
                    if !prints {
                        self.write_control(term, &text);
                        continue;
                    }
                    self.pending.push_str(&text);
                    // A glyph's own character is what the tile stands for,
                    // not damage.
                    if !self.in_glyph {
                        // Characters, not bytes: one CP437 or UTF-8 character
                        // fills one cell however many bytes carried it.
                        let covered = text.chars().count();
                        self.flush(term);
                        self.damage_ending_at_cursor(term, covered);
                    }
                    continue;
                }
                StreamItem::Event { event } => event,
            };

            match *event {
                TileEvent::GlyphStart { tile, flags } => {
                    let flags = GlyphFlags::decode(flags, version);
                    self.in_glyph = true;
                    self.dirty = true;
                    // Glyphs usually go to the map. Inventory and other menus
                    // also emit them for object pictures, and those windows
                    // have higher ids. Once the map is known, do not follow
                    // glyphs into a menu -- that would leave the overlay up
                    // and hide the covering window from the state log.
                    if let Some(current) = self.current_window {
                        if self.map_window.is_none_or(|map| current <= map) {
                            self.map_window = Some(current);
                        }
                    }
                    // An object picture in a menu line is not a map cell. The
                    // menu's text stays plain, as it is in a terminal.
                    let in_menu = self.map_obscured();
                    self.flush(term);
                    // The previous glyph's character is on screen by now;
                    // anchor it before this one moves the cursor on.
                    self.grid.commit(|r, c| term.read_cell(r, c));
                    let (row, col) = term.cursor();
                    // 5.0 sends a real glyph for cells the hero has never
                    // seen, and its tile is a solid opaque black square -- so
                    // a level the player has just arrived on would be painted
                    // black end to end, hiding the terminal's own background.
                    // Whatever was here is still gone, hence the damage rather
                    // than simply skipping the cell.
                    if in_menu || flags.unexplored || flags.nothing {
                        self.grid.damage(row, col);
                    } else {
                        self.grid.place(row, col, tile, flags);
                    }
                }
                TileEvent::GlyphEnd => self.in_glyph = false,
                TileEvent::FrameSync => {
                    self.dirty = false;
                    self.flush(term);
                    self.settle(term, &mut on_settled);
                }
                TileEvent::SelectWindow { winid } => {
                    // `tty_nhgetch` re-announces the current window with no id
                    // as a kludge to force the next select through; it changes
                    // nothing.
                    if winid.is_some() {
                        self.current_window = winid;
                    }
                }
                // Sound needs no terminal action.
                TileEvent::Sound { .. } => {}
            }
        }

        self.flush(term);
        // Settle even without a frame sync. NetHack emits one whenever it
        // waits for a key (`tty_nhgetch`), but nothing else in the stream does
        // -- once the game exits, dgamelaunch's own screens carry no tile
        // codes at all. A batch that ended on a frame sync has already
        // settled.
        if self.dirty {
            self.dirty = false;
            self.settle(term, &mut on_settled);
        }
    }

    /// True when NetHack is drawing into a menu or text window rather than the
    /// map. The state log reads it to tell a menu from the map, and glyphs
    /// drawn while it holds are menu pictures, not map cells.
    ///
    /// It does not hide the overlay. A tty menu blanks the area it covers with
    /// erase codes (`cl_end` from the menu's left edge in
    /// `process_menu_window`, a full clear when it starts at column 0), and
    /// the erase handling retires the tiles in every erased cell. The tiles
    /// the menu did not reach stay, so the map does not blink each time a menu
    /// opens or closes.
    ///
    /// Windows are numbered in creation order and the map is created during
    /// startup, long before any menu, so an id above the map's is a menu or
    /// text window. Comparing against the map's own id rather than a fixed
    /// slot keeps this working whatever order the port creates its windows
    /// in, and leaves the message and status windows -- which share the
    /// screen with the map and are created before it -- correctly excluded.
    pub fn map_obscured(&self) -> bool {
        matches!(
            (self.map_window, self.current_window),
            (Some(map), Some(current)) if current > map
        )
    }

    /// Anchors whatever is safe to anchor, then hands over to the caller to
    /// reconcile and repaint.
    ///
    /// A glyph still open here is one whose character has not arrived -- a
    /// chunk from the server ended between the start-glyph code and the
    /// character it describes. Anchoring it now would record whatever the
    /// cell held before, and the tile would be dropped the moment the real
    /// character landed, so it waits for the batch that closes it.
    fn settle<P: TerminalPort>(&mut self, term: &P, on_settled: &mut impl FnMut(&mut Self, &P)) {
        if !self.in_glyph {
            self.grid.commit(|r, c| term.read_cell(r, c));
        }
        on_settled(self, term);
    }

    /// Writes escape sequences and control codes, retiring the tiles in any
    /// cells an erase code blanks.
    ///
    /// An erased cell holds a space afterwards. A dark floor or unlit corridor
    /// is drawn as a space too, so the character check in
    /// [`TileGrid::prune`] cannot see the change; the erase itself is the
    /// only signal. Erase codes leave the cursor where it was, so the cursor
    /// read after each one is the position it erased from.
    fn write_control<P: TerminalPort>(&mut self, term: &mut P, text: &str) {
        let mut start = 0;
        while let Some((end, n, op)) = next_erase(text, start) {
            self.pending.push_str(&text[start..end]);
            start = end;
            self.flush(term);
            self.damage_erased(term, op, n);
        }
        self.pending.push_str(&text[start..]);
    }

    /// Retires the cells one erase code blanked, given the cursor it ran at.
    fn damage_erased<P: TerminalPort>(&mut self, term: &P, op: u8, n: u32) {
        let (rows, cols) = term.size();
        let (row, col) = term.cursor();
        let grid = &mut self.grid;
        // Inclusive of `to`, clipped to the screen.
        let span = |grid: &mut TileGrid<GlyphFlags>, r: usize, from: usize, to: usize| {
            for c in from..cols.min(to.saturating_add(1)) {
                grid.damage(r, c);
            }
        };
        let end = usize::MAX;

        match (op, n) {
            // Erase characters: n cells from the cursor, at least one.
            (b'X', n) => span(grid, row, col, col.saturating_add(n.max(1) as usize - 1)),
            // Erase in line: 0 to the end, 1 from the start, 2 the whole line.
            (b'K', 0) => span(grid, row, col, end),
            (b'K', 1) => span(grid, row, 0, col),
            (b'K', _) => span(grid, row, 0, end),
            // Erase in display. From the home position, "to the end" is all
            // of it.
            (_, 2..) => grid.clear(),
            (_, 0) if (row, col) == (0, 0) => grid.clear(),
            (_, 0) => {
                span(grid, row, col, end);
                for r in row + 1..rows {
                    span(grid, r, 0, end);
                }
            }
            (_, _) => {
                for r in 0..row {
                    span(grid, r, 0, end);
                }
                span(grid, row, 0, col);
            }
        }
    }

    /// Retires the `count` cells ending at the cursor, which is where a
    /// printing write of that many characters must have landed.
    fn damage_ending_at_cursor<P: TerminalPort>(&mut self, term: &P, count: usize) {
        let (rows, cols) = term.size();
        if count > rows * cols {
            // More than a screenful: we cannot say what survived.
            self.grid.clear();
            return;
        }

        let (mut row, mut col) = term.cursor();
        for _ in 0..count {
            if col == 0 {
                if row == 0 {
                    return;
                }
                row -= 1;
                col = cols;
            }
            col -= 1;
            self.grid.damage(row, col);
        }
    }

    /// Writes everything buffered so far. The terminal has processed it when
    /// this returns, so the cursor can be read straight after.
    fn flush<P: TerminalPort>(&mut self, term: &mut P) {
        if !self.pending.is_empty() {
            term.write(&std::mem::take(&mut self.pending));
        }
    }
}

/// Finds the next CSI erase code at or after byte `from`: erase in display
/// (`J`), erase in line (`K`) or erase characters (`X`), each with an optional
/// number. NetHack's tty port clears with `ESC[K` and `ESC[J`, and the screen
/// with `ESC[H ESC[2J`. Gives the byte just past the code, the number (0 when
/// absent), and the letter.
fn next_erase(text: &str, from: usize) -> Option<(usize, u32, u8)> {
    let bytes = text.as_bytes();
    let mut i = from;
    while let Some(offset) = bytes[i..].iter().position(|&b| b == 0x1b) {
        let esc = i + offset;
        if bytes.get(esc + 1) == Some(&b'[') {
            let digits = esc + 2;
            let digits_end = digits
                + bytes[digits..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
            if let Some(&op @ (b'J' | b'K' | b'X')) = bytes.get(digits_end) {
                let n = match &text[digits..digits_end] {
                    "" => 0,
                    // Too many digits for a u32 still means "a lot".
                    d => d.parse().unwrap_or(u32::MAX),
                };
                return Some((digits_end + 1, n, op));
            }
        }
        i = esc + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const COLS: usize = 80;

    /// A terminal that understands just enough to be useful: `ESC[row;colH`
    /// moves the cursor (0-based here, to keep the test arithmetic obvious),
    /// `ESC[K` and `ESC[2J` blank cells, and any other escape sequence is
    /// consumed without touching a cell. The cursor advances one column per
    /// printable character.
    #[derive(Default)]
    struct FakeTerminal {
        cells: HashMap<(usize, usize), char>,
        row: usize,
        col: usize,
        written: String,
        /// An escape sequence in progress, after the `ESC`.
        esc: Option<String>,
        writes: usize,
        /// How many characters had been written at each cursor read.
        cursor_reads: RefCell<Vec<usize>>,
    }

    impl TerminalPort for FakeTerminal {
        fn write(&mut self, text: &str) {
            self.writes += 1;
            for ch in text.chars() {
                self.written.push(ch);
                if let Some(esc) = self.esc.as_mut() {
                    esc.push(ch);
                    if esc.len() == 1 {
                        if ch != '[' {
                            self.esc = None; // a two-byte escape
                        }
                    } else if ('\x40'..='\x7e').contains(&ch) {
                        let seq = self.esc.take().unwrap();
                        self.run(&seq);
                    }
                } else if ch == '\x1b' {
                    self.esc = Some(String::new());
                } else if ch == '\n' {
                    self.row += 1;
                    self.col = 0;
                } else {
                    self.cells.insert((self.row, self.col), ch);
                    self.col += 1;
                }
            }
        }

        fn cursor(&self) -> (usize, usize) {
            self.cursor_reads
                .borrow_mut()
                .push(self.written.chars().count());
            (self.row, self.col)
        }

        fn size(&self) -> (usize, usize) {
            (24, COLS)
        }

        fn read_cell(&self, row: usize, col: usize) -> Option<char> {
            Some(*self.cells.get(&(row, col)).unwrap_or(&' '))
        }
    }

    impl FakeTerminal {
        fn run(&mut self, seq: &str) {
            if seq == "[K" {
                for c in self.col..COLS {
                    self.cells.remove(&(self.row, c));
                }
            } else if seq == "[2J" {
                self.cells.clear();
            } else if let Some((r, c)) = seq
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix('H'))
                .and_then(|s| s.split_once(';'))
            {
                if let (Ok(r), Ok(c)) = (r.parse(), c.parse()) {
                    self.row = r;
                    self.col = c;
                }
            }
        }

        fn set_cursor(&mut self, row: usize, col: usize) {
            self.row = row;
            self.col = col;
        }
    }

    /// Text that lands in cells.
    fn text(s: &str) -> StreamItem {
        bytes(s.as_bytes())
    }

    fn bytes(b: &[u8]) -> StreamItem {
        StreamItem::Text {
            bytes: b.to_vec(),
            prints: true,
        }
    }

    /// Escape sequences and control codes, which land in none.
    fn ctrl(s: &str) -> StreamItem {
        StreamItem::Text {
            bytes: s.as_bytes().to_vec(),
            prints: false,
        }
    }

    fn event(event: TileEvent) -> StreamItem {
        StreamItem::Event { event }
    }

    fn glyph(tile: u32) -> StreamItem {
        glyph_flags(tile, 0)
    }

    /// `flags` is the raw 5.0 `MG_*` bitmask.
    fn glyph_flags(tile: u32, flags: u32) -> StreamItem {
        event(TileEvent::GlyphStart { tile, flags })
    }

    const MG_PET: u32 = 0x0010;
    const MG_UNEXPL: u32 = 0x0800;

    fn glyph_end() -> StreamItem {
        event(TileEvent::GlyphEnd)
    }

    fn frame_sync() -> StreamItem {
        event(TileEvent::FrameSync)
    }

    fn select(winid: Option<i64>) -> StreamItem {
        event(TileEvent::SelectWindow { winid })
    }

    /// A player, its terminal, and a count of settles.
    #[derive(Default)]
    struct Rig {
        term: FakeTerminal,
        player: StreamPlayer,
        settles: usize,
        /// What to do on settle, beyond counting it.
        on_settle: Settle,
    }

    #[derive(Default, Clone, Copy)]
    enum Settle {
        #[default]
        Nothing,
        Resolve,
        Prune,
    }

    impl Rig {
        fn resolving() -> Self {
            Rig {
                on_settle: Settle::Resolve,
                ..Rig::default()
            }
        }

        fn feed(&mut self, items: &[StreamItem]) {
            self.feed_as(NetHackVersion::V50, items);
        }

        fn feed_as(&mut self, version: NetHackVersion, items: &[StreamItem]) {
            let mut settles = 0;
            let mode = self.on_settle;
            self.player
                .feed(&mut self.term, items, version, |player, term| {
                    settles += 1;
                    let read = |r, c| term.read_cell(r, c);
                    match mode {
                        Settle::Nothing => {}
                        Settle::Resolve => player.grid.resolve(read),
                        Settle::Prune => player.grid.prune(read),
                    }
                });
            self.settles += settles;
        }

        /// What the view does after a batch: anchor and prune.
        fn resolve(&mut self) {
            let term = &self.term;
            self.player.grid.resolve(|r, c| term.read_cell(r, c));
        }

        fn tile(&self, row: usize, col: usize) -> Option<u32> {
            self.player.grid.get(row, col).map(|e| e.tile)
        }

        fn has(&self, row: usize, col: usize) -> bool {
            self.player.grid.get(row, col).is_some()
        }
    }

    #[test]
    fn writes_plain_text_through_to_the_terminal_unchanged() {
        let mut rig = Rig::default();
        rig.feed(&[text("hello")]);
        assert_eq!(rig.term.written, "hello");
    }

    #[test]
    fn decodes_ibmgraphics_bytes_so_they_reach_a_cell() {
        // 0xcd is a horizontal wall. A terminal drops it as invalid UTF-8, and
        // the cell then stays empty -- which is how the overlay learns what a
        // glyph landed on, so the whole map goes with it.
        let mut rig = Rig::default();
        rig.feed(&[glyph(1274), bytes(&[0xcd]), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.term.written, "═");
        let entry = rig.player.grid.get(0, 0).unwrap();
        assert_eq!((entry.tile, entry.ch), (1274, '═'));
    }

    #[test]
    fn counts_a_multi_byte_character_as_one_cell_of_damage() {
        // A tile in the cell a UTF-8 character is about to land on, and one to
        // its left. Counting bytes rather than characters would retire both.
        let mut rig = Rig::default();
        rig.feed(&[
            glyph(10),
            text("a"),
            glyph_end(),
            glyph(11),
            text("b"),
            glyph_end(),
        ]);
        rig.resolve();
        assert_eq!(rig.player.grid.len(), 2);

        // Two bytes, one column: only the cell it lands on may be retired.
        rig.term.set_cursor(0, 1);
        rig.feed(&[bytes(&[0xc3, 0xba])]);
        rig.resolve();

        assert_eq!(rig.tile(0, 0), Some(10));
    }

    #[test]
    fn places_a_tile_at_the_cursor_position_after_the_preceding_text() {
        // Five characters, then a glyph: the glyph belongs in column 5.
        let mut rig = Rig::default();
        rig.feed(&[text("abcde"), glyph(344), text("d"), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.tile(0, 5), Some(344));
    }

    #[test]
    fn draws_nothing_for_a_cell_the_hero_has_never_seen() {
        // 5.0 sends a real glyph for every unvisited cell, and its tile is a
        // solid opaque black square. Painting it blacks out the whole map on
        // arrival.
        let mut rig = Rig::default();
        rig.feed(&[glyph_flags(1469, MG_UNEXPL), text(" "), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.player.grid.len(), 0);
    }

    #[test]
    fn draws_nothing_for_a_cell_known_to_hold_nothing() {
        let mut rig = Rig::default();
        rig.feed(&[glyph_flags(1469, 0x0400), text(" "), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.player.grid.len(), 0);
    }

    #[test]
    fn reads_the_unexplored_bit_only_on_5_0() {
        // 3.6 has no such flag; the same bit means something else there, and
        // the glyph is a real one.
        let mut rig = Rig::default();
        rig.feed_as(
            NetHackVersion::V36,
            &[glyph_flags(1469, MG_UNEXPL), text("s"), glyph_end()],
        );
        rig.resolve();

        assert_eq!(rig.tile(0, 0), Some(1469));
    }

    #[test]
    fn retires_a_tile_when_its_cell_goes_back_to_being_unexplored() {
        let mut rig = Rig::default();
        rig.feed(&[glyph(344), text("d"), glyph_end()]);
        rig.resolve();
        assert_eq!(rig.tile(0, 0), Some(344));

        // Amnesia and a forgotten level both redraw seen terrain as
        // unexplored.
        rig.term.set_cursor(0, 0);
        rig.feed(&[glyph_flags(1469, MG_UNEXPL), text(" "), glyph_end()]);
        rig.resolve();

        assert!(!rig.has(0, 0));
    }

    #[test]
    fn reads_the_cursor_only_after_the_text_before_the_glyph_is_written() {
        // The order that matters: the glyph's cell is where the cursor is once
        // every character before it has been processed, and not before.
        let mut rig = Rig::default();
        rig.feed(&[text("abcde"), glyph(1)]);

        let reads = rig.term.cursor_reads.borrow();
        assert!(!reads.is_empty());
        assert!(reads.iter().all(|&n| n == 5), "{reads:?}");
    }

    #[test]
    fn places_consecutive_glyphs_in_consecutive_cells() {
        let mut rig = Rig::default();
        rig.feed(&[
            glyph(10),
            text("-"),
            glyph_end(),
            glyph(11),
            text("|"),
            glyph_end(),
            glyph(12),
            text("."),
            glyph_end(),
        ]);
        rig.resolve();

        assert_eq!(rig.tile(0, 0), Some(10));
        assert_eq!(rig.tile(0, 1), Some(11));
        assert_eq!(rig.tile(0, 2), Some(12));
    }

    #[test]
    fn carries_the_decoded_flags_onto_the_placed_tile() {
        let mut rig = Rig::default();
        rig.feed(&[glyph_flags(7, MG_PET), text("d"), glyph_end()]);
        rig.resolve();

        let pet = GlyphFlags {
            pet: true,
            ..GlyphFlags::default()
        };
        assert_eq!(rig.player.grid.get(0, 0).map(|e| e.flags), Some(pet));
    }

    #[test]
    fn tracks_the_cursor_across_a_newline() {
        let mut rig = Rig::default();
        rig.feed(&[text("ab\nxy"), glyph(5), text("@"), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.tile(1, 2), Some(5));
    }

    #[test]
    fn signals_a_frame_only_once_the_terminal_has_processed_the_frame() {
        let mut rig = Rig::default();
        let mut seen = String::new();
        rig.player.feed(
            &mut rig.term,
            &[text("map"), frame_sync()],
            NetHackVersion::V50,
            |_, term| seen = term.written.clone(),
        );
        assert_eq!(seen, "map");
    }

    #[test]
    fn signals_each_frame_in_a_multi_frame_batch() {
        let mut rig = Rig::default();
        rig.feed(&[text("a"), frame_sync(), text("b"), frame_sync()]);
        assert_eq!(rig.settles, 2);
    }

    #[test]
    fn keeps_text_and_tile_placement_ordered_across_separate_feeds() {
        let mut rig = Rig::default();
        rig.feed(&[text("abc")]);
        rig.feed(&[glyph(42), text("@"), glyph_end()]);
        rig.resolve();

        assert_eq!(rig.term.written, "abc@");
        assert_eq!(rig.tile(0, 3), Some(42));
    }

    #[test]
    fn ignores_events_that_need_no_terminal_action() {
        let mut rig = Rig::default();
        rig.feed(&[
            select(Some(3)),
            event(TileEvent::Sound { id: Some(7) }),
            glyph_end(),
            text("ok"),
        ]);
        assert_eq!(rig.term.written, "ok");
    }

    #[test]
    fn writes_nothing_at_all_for_an_empty_batch() {
        let mut rig = Rig::default();
        rig.feed(&[]);
        assert_eq!(rig.term.writes, 0);
        assert_eq!(rig.settles, 0);
    }

    #[test]
    fn records_the_character_the_glyph_itself_wrote() {
        let mut rig = Rig::default();
        rig.feed(&[
            glyph(5),
            text("@"),
            glyph_end(),
            glyph(6),
            text("d"),
            glyph_end(),
        ]);
        assert_eq!(rig.player.grid.get(0, 0).map(|e| e.ch), Some('@'));
    }

    #[test]
    fn retires_a_tile_when_a_menu_writes_over_its_cell_later_in_the_frame() {
        // The artifact bug. An unlit map cell is drawn as a space, and the
        // menu covering it writes a space too, so nothing about the cell's
        // contents changes -- only the fact that something wrote there.
        let mut rig = Rig::resolving();
        rig.feed(&[
            ctrl("\x1b[0;0H"),
            glyph(2360),
            text(" "),
            glyph_end(),
            ctrl("\x1b[0;0H"),
            text(" Weapons"),
        ]);
        assert_eq!(rig.player.grid.len(), 0);
    }

    #[test]
    fn keeps_the_tiles_the_covering_window_did_not_reach() {
        let mut rig = Rig::resolving();
        rig.feed(&[
            ctrl("\x1b[0;0H"),
            glyph(10),
            text("@"),
            glyph_end(),
            ctrl("\x1b[5;40H"),
            text("Weapons"),
        ]);
        assert_eq!(rig.tile(0, 0), Some(10));
    }

    #[test]
    fn retires_exactly_the_cells_a_write_covered_counting_back_from_the_cursor() {
        // Four tiles in a row, then two characters written over the middle two.
        let mut rig = Rig::resolving();
        rig.feed(&[
            ctrl("\x1b[0;0H"),
            glyph(1),
            text("a"),
            glyph_end(),
            glyph(2),
            text("b"),
            glyph_end(),
            glyph(3),
            text("c"),
            glyph_end(),
            glyph(4),
            text("d"),
            glyph_end(),
            ctrl("\x1b[0;1H"),
            text("xy"),
        ]);

        assert_eq!(rig.tile(0, 0), Some(1));
        assert!(!rig.has(0, 1));
        assert!(!rig.has(0, 2));
        assert_eq!(rig.tile(0, 3), Some(4));
    }

    #[test]
    fn damage_wraps_back_to_the_end_of_the_previous_row() {
        let mut rig = Rig::resolving();
        rig.feed(&[ctrl("\x1b[0;79H"), glyph(1), text("a"), glyph_end()]);
        assert_eq!(rig.tile(0, 79), Some(1));

        // Two characters that end with the cursor at (1, 1) cover (1, 0) and
        // the last cell of the row above.
        rig.feed(&[ctrl("\x1b[0;79H"), text("\ny")]);

        assert!(!rig.has(0, 79));
    }

    #[test]
    fn does_not_treat_the_glyphs_own_character_as_damage() {
        let mut rig = Rig::resolving();
        rig.feed(&[glyph(7), text("@"), glyph_end()]);
        assert_eq!(rig.tile(0, 0), Some(7));
    }

    #[test]
    fn does_not_anchor_a_glyph_whose_character_has_not_arrived_yet() {
        // A chunk from the server can end between the start-glyph code and
        // the character that follows it. Anchoring to whatever the cell holds
        // at that moment records the wrong character, and the tile is then
        // dropped the instant the real one lands.
        let mut rig = Rig {
            on_settle: Settle::Prune,
            ..Rig::default()
        };
        rig.feed(&[ctrl("\x1b[0;0H"), glyph(42)]);
        rig.feed(&[text("@"), glyph_end()]);

        let entry = rig.player.grid.get(0, 0).unwrap();
        assert_eq!((entry.tile, entry.ch), (42, '@'));
    }

    #[test]
    fn settles_at_the_end_of_a_batch_even_without_a_frame_sync() {
        // Once NetHack exits, the dgamelaunch menus that follow contain no
        // tile codes at all. Waiting for a frame sync means never looking
        // again, and the last frame's tiles stay painted over the launcher.
        let mut rig = Rig::default();
        rig.feed(&[text("l) Login")]);
        assert!(rig.settles > 0);
    }

    #[test]
    fn still_signals_a_frame_when_the_frame_carried_no_text() {
        let mut rig = Rig::default();
        rig.feed(&[frame_sync()]);
        assert_eq!(rig.settles, 1);
    }

    // Window tracking.
    //
    // NetHack announces which of its windows it is drawing into. A menu or
    // text window is created after the map window, so it always has a higher
    // id, and anything it does not paint over keeps showing the map
    // underneath -- tty menus only clear the lines they use.

    /// Gets to a state where the map window has been identified.
    fn playing() -> Rig {
        let mut rig = Rig::default();
        rig.feed(&[select(Some(3)), glyph(344), text("@"), glyph_end()]);
        rig
    }

    #[test]
    fn does_not_call_the_map_obscured_before_it_has_seen_one() {
        let mut rig = Rig::default();
        rig.feed(&[select(Some(5)), text("dgamelaunch")]);
        assert!(!rig.player.map_obscured());
    }

    #[test]
    fn learns_which_window_the_map_is_from_the_window_a_glyph_is_drawn_in() {
        assert!(!playing().player.map_obscured());
    }

    #[test]
    fn reports_the_map_obscured_while_a_menu_window_is_being_drawn() {
        let mut rig = playing();
        rig.feed(&[select(Some(6)), text("Options")]);
        assert!(rig.player.map_obscured());
    }

    #[test]
    fn stops_reporting_it_obscured_once_the_map_is_drawn_again() {
        let mut rig = playing();
        rig.feed(&[select(Some(6)), text("Options")]);
        rig.feed(&[select(Some(3)), glyph(344), text("@"), glyph_end()]);
        assert!(!rig.player.map_obscured());
    }

    #[test]
    fn does_not_treat_the_message_and_status_windows_as_covering_the_map() {
        // These are created before the map and share the screen with it;
        // every message would otherwise blank the tiles.
        let mut rig = playing();
        rig.feed(&[select(Some(1)), text("You see here a rock.")]);
        assert!(!rig.player.map_obscured());
    }

    #[test]
    fn ignores_the_re_select_code_tty_nhgetch_emits_with_no_window_id() {
        let mut rig = playing();
        rig.feed(&[select(None)]);
        assert!(!rig.player.map_obscured());
    }

    #[test]
    fn does_not_treat_a_menu_as_the_map_just_because_the_menu_draws_a_glyph() {
        // Inventory lines carry object glyphs. If those reassign the map
        // window, the overlay stays up and the state log never sees a covering
        // menu.
        let mut rig = playing();
        rig.feed(&[
            select(Some(6)),
            glyph(800),
            text(")"),
            glyph_end(),
            text(" a spear"),
        ]);
        assert!(rig.player.map_obscured());
    }

    // Erase codes.

    /// One map cell drawn the way tty_print_glyph draws it.
    fn cell(row: usize, col: usize, ch: &str, tile: u32) -> Vec<StreamItem> {
        vec![
            ctrl(&format!("\x1b[{row};{col}H")),
            glyph(tile),
            text(ch),
            glyph_end(),
        ]
    }

    /// A map with dark floor (drawn as spaces) at row 2, columns 3, 5 and 10,
    /// the hero at row 2 column 20, and a lit floor at row 4 column 7.
    ///
    /// The spaces are the point: erasing a cell leaves a space, so only the
    /// erase itself can tell the overlay that a dark floor tile is gone.
    fn map() -> Rig {
        let mut rig = Rig::resolving();
        let mut items = vec![select(Some(3))];
        items.extend(cell(2, 3, " ", 100));
        items.extend(cell(2, 5, " ", 100));
        items.extend(cell(2, 10, " ", 100));
        items.extend(cell(2, 20, "@", 344));
        items.extend(cell(4, 7, ".", 100));
        items.push(frame_sync());
        rig.feed(&items);
        rig
    }

    #[test]
    fn retires_the_tiles_an_erase_to_end_of_line_blanks_from_the_cursor_on() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;4H\x1b[K")]);

        assert!(rig.has(2, 3));
        assert!(!rig.has(2, 5));
        assert!(!rig.has(2, 10));
        assert!(!rig.has(2, 20));
        assert!(rig.has(4, 7));
    }

    #[test]
    fn retires_the_tiles_an_erase_to_start_of_line_blanks_up_to_the_cursor() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;5H\x1b[1K")]);

        assert!(!rig.has(2, 3));
        assert!(!rig.has(2, 5));
        assert!(rig.has(2, 10));
    }

    #[test]
    fn retires_a_whole_line_on_an_erase_of_the_line() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;15H\x1b[2K")]);

        assert_eq!(
            [rig.has(2, 3), rig.has(2, 5), rig.has(2, 10), rig.has(2, 20)],
            [false; 4]
        );
        assert!(rig.has(4, 7));
    }

    #[test]
    fn retires_everything_after_the_cursor_on_an_erase_below() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;6H\x1b[J")]);

        assert!(rig.has(2, 3));
        assert!(rig.has(2, 5));
        assert!(!rig.has(2, 10));
        assert!(!rig.has(4, 7));
    }

    #[test]
    fn retires_everything_before_the_cursor_on_an_erase_above() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[4;7H\x1b[1J")]);

        assert!(rig.player.grid.is_empty());
    }

    #[test]
    fn retires_every_tile_when_the_screen_is_cleared() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[H\x1b[2J")]);
        assert_eq!(rig.player.grid.len(), 0);
    }

    #[test]
    fn retires_every_tile_on_an_erase_below_from_the_home_position() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[0;0H\x1b[J")]);
        assert!(rig.player.grid.is_empty());
    }

    #[test]
    fn retires_just_the_cells_an_erase_of_characters_covers() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;4H\x1b[3X")]);

        assert!(rig.has(2, 3));
        assert!(!rig.has(2, 5));
        assert!(rig.has(2, 10));
    }

    #[test]
    fn reads_each_erases_cursor_separately_when_several_share_one_write() {
        let mut rig = map();
        rig.feed(&[ctrl("\x1b[2;8H\x1b[K\x1b[4;0H\x1b[K")]);

        assert!(rig.has(2, 5));
        assert!(!rig.has(2, 10));
        assert!(!rig.has(4, 7));
    }

    #[test]
    fn keeps_the_maps_tiles_outside_an_inset_menu() {
        // process_menu_window: each menu line is cleared from the menu's left
        // edge, then written. The map to the left and below stays on screen.
        let mut rig = map();
        rig.feed(&[
            select(Some(6)),
            ctrl("\x1b[2;8H\x1b[K"),
            text("a - a long sword"),
            ctrl("\x1b[3;8H\x1b[K"),
            text("(end)"),
            frame_sync(),
        ]);

        assert!(rig.player.map_obscured());
        assert!(rig.has(2, 3));
        assert!(rig.has(2, 5));
        assert!(rig.has(4, 7));
        assert!(!rig.has(2, 10));
        assert!(!rig.has(2, 20));
    }

    #[test]
    fn places_no_tile_for_an_object_picture_in_a_menu_line() {
        let mut rig = map();
        let mut items = vec![select(Some(6))];
        items.extend(cell(6, 9, ")", 800));
        items.push(text(" a spear"));
        rig.feed(&items);

        assert!(!rig.has(6, 9));
    }

    #[test]
    fn puts_tiles_back_when_the_map_is_redrawn_after_the_menu() {
        let mut rig = map();
        rig.feed(&[
            select(Some(6)),
            ctrl("\x1b[2;8H\x1b[K"),
            text("a - a long sword"),
        ]);

        let mut items = vec![select(Some(3))];
        items.extend(cell(2, 10, " ", 100));
        items.extend(cell(2, 20, "@", 344));
        items.push(frame_sync());
        rig.feed(&items);

        assert!(rig.has(2, 10));
        assert!(rig.has(2, 20));
    }
}
