//! Builds the text files for a per-profile LLM state directory.
//!
//! The client can only see what the tty already drew. This module turns that
//! into a handful of snapshots. `statelog::write_files` writes them.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::LazyLock;

use regex::Regex;

pub const MESSAGE_LIMIT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    Inventory,
    Overview,
    Container,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelTile {
    pub row: usize,
    pub col: usize,
    pub ch: char,
}

#[derive(Debug, Clone, Copy)]
pub struct ObserveInput<'a> {
    pub screen: &'a str,
    pub tiles: &'a [LevelTile],
    pub rows: usize,
    pub cols: usize,
    pub map_obscured: bool,
    pub now: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSnapshot {
    pub screen: String,
    pub level: Option<String>,
    pub messages: String,
    pub inventory: Option<String>,
    pub dungeon: Option<String>,
}

/// Reads one terminal cell. `None` is an empty cell.
///
/// This is a trait, not a string, so the terminal grid can be read in place
/// without a copy of the whole screen first.
pub trait CellReader {
    fn cell(&self, row: usize, col: usize) -> Option<char>;
}

impl<F: Fn(usize, usize) -> Option<char>> CellReader for F {
    fn cell(&self, row: usize, col: usize) -> Option<char> {
        self(row, col)
    }
}

#[derive(Debug, Default)]
pub struct MessageLog {
    items: VecDeque<String>,
    last: Option<String>,
}

/// Dumps a rectangular character grid. Trailing spaces on a line are dropped
/// so the file is readable. The cells themselves stay in place.
pub fn render_grid(rows: usize, cols: usize, reader: &impl CellReader) -> String {
    let mut out = String::new();
    for row in 0..rows {
        let line: String = (0..cols)
            .map(|col| reader.cell(row, col).unwrap_or(' '))
            .collect();
        out.push_str(line.trim_end_matches(' '));
        out.push('\n');
    }
    out
}

/// Glyph characters laid onto a screen-sized grid.
pub fn render_level(tiles: &[LevelTile], rows: usize, cols: usize) -> String {
    let at: HashMap<(usize, usize), char> = tiles.iter().map(|t| ((t.row, t.col), t.ch)).collect();
    render_grid(rows, cols, &|row, col| at.get(&(row, col)).copied())
}

/// Map rows of a tty screen: message on row 0, two status lines at the
/// bottom. Used when no tile glyphs are available.
pub fn map_region(screen: &str) -> String {
    let lines: Vec<&str> = screen
        .strip_suffix('\n')
        .unwrap_or(screen)
        .split('\n')
        .collect();
    if lines.len() <= 3 {
        return format!("{}\n", lines.join("\n"));
    }
    format!("{}\n", lines[1..lines.len() - 2].join("\n"))
}

static MORE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"\s*--More--\s*$"));

pub fn normalize_message(line: &str) -> Option<String> {
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = MORE_SUFFIX.replace(&collapsed, "");
    let trimmed = trimmed.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl MessageLog {
    /// Returns whether the line was new. A repeat of the last message is a
    /// redraw of the same topline, not a second event.
    pub fn push_from_topline(&mut self, line: &str) -> bool {
        let Some(next) = normalize_message(line) else {
            return false;
        };
        if self.last.as_ref() == Some(&next) {
            return false;
        }
        self.items.push_back(next.clone());
        self.last = Some(next);
        if self.items.len() > MESSAGE_LIMIT {
            self.items.pop_front();
        }
        true
    }

    pub fn render(&self) -> String {
        self.items.iter().map(|m| format!("{m}\n")).collect()
    }
}

/// Compiles a pattern that is fixed in this file, so a failure is a bug here.
///
/// The TS patterns used the `u` flag. Rust regex is Unicode by default, but
/// its `\d` matches all Unicode digits where JS `\d` is ASCII only, so the
/// patterns spell `[0-9]`. JS `m` and `i` map to `(?m)` and `(?i)`.
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("fixed pattern")
}

static ITEM_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^[a-zA-Z] - (?:a |an |the |[0-9]+ )|^\$ - |^[a-zA-Z] - .+\((?:being worn|weapon in hand|alternate weapon|in quiver|at the ready)",
    )
});

static NOT_INVENTORY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)pick up what|what do you want to drop|put (?:in|into) what|take out what|what do you want to name",
    )
});

/// The heading `container_contents` puts above a contents window. The window
/// clears the message row, so nothing sits left of it but the menu margin.
static CONTAINER_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*Contents of (.+):$"));

static STATUS_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^Dlvl:"));
static MORE_AT_LINE_END: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)--More--$"));
static CONTENTS_ITEM: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^ {2}\S"));

static BRANCH_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"The Dungeons of Doom:|The Gnomish Mines:|Gehennom:|The Quest:|Sokoban:|Fort Ludios:|The Elemental Planes:|Vlad's Tower:",
    )
});
static YOU_ARE_HERE: LazyLock<Regex> = LazyLock::new(|| re(r"<- You (?:are|were) here\."));
static LEVEL_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^Level [0-9]+:"));
static MENU_PAGE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)\(([0-9]+) of ([0-9]+)\)\s*$"));
/// The turn counter on the status line. Shown only with `OPTIONS=time`.
static TURN: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|\s)T:([0-9]+)\b"));

/// The turn on the status line of `screen`, if it shows one.
fn turn_on(screen: &str) -> Option<u64> {
    TURN.captures_iter(screen).last()?.get(1)?.as_str().parse().ok()
}

fn turn_text(turn: Option<u64>) -> String {
    match turn {
        Some(n) => n.to_string(),
        None => "unknown (the status line shows T: only with OPTIONS=time)".to_string(),
    }
}

/// A live file: the turn, then the body.
fn with_turn(turn: Option<u64>, body: &str) -> String {
    format!("Turn: {}\n\n{body}", turn_text(turn))
}

pub fn container_name(text: &str) -> Option<&str> {
    CONTAINER_HEADING
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// A contents list taller than the screen clears it and pages with --More--.
/// The later pages carry no heading: just items, each behind the two-space
/// margin `container_contents` prints. A status line rules a screen out,
/// because the pager wiped those. This keeps the redrawn map, whose topline
/// may also end in --More--, from being taken for another page.
fn is_contents_continuation(text: &str) -> bool {
    !STATUS_LINE.is_match(text) && MORE_AT_LINE_END.is_match(text) && CONTENTS_ITEM.is_match(text)
}

pub fn classify_overlay(text: &str) -> OverlayKind {
    if is_overview(text) {
        OverlayKind::Overview
    } else if container_name(text).is_some() {
        OverlayKind::Container
    } else if is_inventory(text) {
        OverlayKind::Inventory
    } else {
        OverlayKind::Other
    }
}

fn is_overview(text: &str) -> bool {
    YOU_ARE_HERE.is_match(text)
        || BRANCH_HEADING.is_match(text)
        || LEVEL_LINE.find_iter(text).count() >= 2
}

fn is_inventory(text: &str) -> bool {
    if NOT_INVENTORY.is_match(text) {
        return false;
    }
    text.split('\n')
        .filter(|line| ITEM_LINE.is_match(line.trim()))
        .count()
        >= 2
}

pub fn captured_file(label: &str, captured_at: &str, turn: Option<u64>, body: &str) -> String {
    let body = body.trim_end_matches('\n');
    let turn = turn_text(turn);
    format!(
        "Captured: {captured_at}\nTurn: {turn}\nNote: {label}. This is not live; it is the last time the player opened this view.\n\n{body}\n"
    )
}

pub fn readme_text() -> &'static str {
    "# NetHack tiles client — game state

This folder is a live dump of what the tiles client can see. Point an LLM at it.
The play UI does not show this. Files named here are replaced as the game runs;
anything else in this folder is left alone.

| File | What it is |
| --- | --- |
| `screen.txt` | The current terminal, as ASCII. |
| `level.txt` | The current level layout. From tiles when the server sends them, otherwise the map region of the screen. Kept while a menu covers the map. |
| `messages.txt` | The last 1,000 distinct top-line messages. |
| `inventory.txt` | Last inventory-like menu the player opened, then the contents of each bag or box the player looked inside. Check each `Captured:` line; it may be stale. |
| `dungeon.txt` | Last `^o` dungeon overview. Same staleness rule as inventory. |

Each file starts with the game turn it shows, from the `T:` on the status line.

These files are deleted when a new session connects, so they never mix two games.
"
}

pub fn files_from_snapshot(snapshot: LogSnapshot) -> HashMap<String, String> {
    let mut files = HashMap::from([
        ("README.md".to_string(), readme_text().to_string()),
        ("screen.txt".to_string(), snapshot.screen),
        ("messages.txt".to_string(), snapshot.messages),
    ]);
    for (name, body) in [
        ("level.txt", snapshot.level),
        ("inventory.txt", snapshot.inventory),
        ("dungeon.txt", snapshot.dungeon),
    ] {
        if let Some(body) = body {
            files.insert(name.to_string(), body);
        }
    }
    files
}

/// Session-scoped snapshotter. Call [`StateLog::ingest`] after the terminal
/// has settled, and write whatever it returns.
#[derive(Debug, Default)]
pub struct StateLog {
    messages: MessageLog,
    level: Option<String>,
    inventory: Option<String>,
    dungeon: Option<String>,
    inventory_pages: BTreeMap<u64, String>,
    /// A Vec, not a map, so the file lists containers in the order first
    /// seen, and a fresh look at one replaces it where it stands.
    containers: Vec<(String, Container)>,
    pending_container: Option<String>,
    /// The last turn the status line showed. A menu can cover the status
    /// lines, so a capture takes this rather than reading its own screen.
    turn: Option<u64>,
}

#[derive(Debug)]
struct Container {
    pages: Vec<String>,
    at: String,
    turn: Option<u64>,
}

impl StateLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ingest(&mut self, input: &ObserveInput) -> HashMap<String, String> {
        if let Some(turn) = turn_on(input.screen) {
            self.turn = Some(turn);
        }
        let kind = classify_overlay(input.screen);
        let mut container_page = false;

        match kind {
            OverlayKind::Inventory => {
                self.inventory = Some(self.capture_inventory(input.screen, input.now));
                self.pending_container = None;
            }
            OverlayKind::Overview => {
                self.dungeon = Some(captured_file(
                    "last viewed dungeon overview (^o)",
                    input.now,
                    self.turn,
                    input.screen,
                ));
                self.pending_container = None;
            }
            _ => container_page = self.capture_container(input),
        }

        let menu_up = input.map_obscured || kind != OverlayKind::Other || container_page;

        // A menu covers the map, so the screen now holds no level and no
        // topline. Keep the last of each instead.
        if !menu_up {
            let topline = input.screen.split('\n').next().unwrap_or("");
            self.messages.push_from_topline(topline);
            let level = if input.tiles.is_empty() {
                map_region(input.screen)
            } else {
                render_level(input.tiles, input.rows, input.cols)
            };
            self.level = Some(with_turn(self.turn, &level));
        }

        // Bag contents go with the inventory: they are what the player
        // carries, and one file is one place to look.
        let inventory: Vec<String> = self.inventory.iter().cloned().chain(self.render_containers()).collect();
        files_from_snapshot(LogSnapshot {
            screen: with_turn(self.turn, input.screen),
            level: self.level.clone(),
            messages: with_turn(self.turn, &self.messages.render()),
            inventory: (!inventory.is_empty()).then(|| inventory.join("\n")),
            dungeon: self.dungeon.clone(),
        })
    }

    /// Starts a capture on a `Contents of ...:` heading and extends it while
    /// --More-- pages of the same window follow. Returns whether this screen
    /// belonged to a contents window, so the caller can treat it as a menu.
    fn capture_container(&mut self, input: &ObserveInput) -> bool {
        if let Some(name) = container_name(input.screen) {
            let fresh = Container {
                pages: vec![input.screen.to_string()],
                at: input.now.to_string(),
                turn: self.turn,
            };
            match self.containers.iter_mut().find(|(n, _)| n == name) {
                Some((_, c)) => *c = fresh,
                None => self.containers.push((name.to_string(), fresh)),
            }
            self.pending_container = Some(name.to_string());
            return true;
        }
        let pending = self
            .pending_container
            .take()
            .and_then(|name| self.containers.iter_mut().find(|(n, _)| *n == name));
        if let Some((name, c)) = pending {
            if is_contents_continuation(input.screen) {
                c.pages.push(input.screen.to_string());
                c.at = input.now.to_string();
                c.turn = self.turn;
                self.pending_container = Some(name.clone());
                return true;
            }
        }
        false
    }

    fn render_containers(&self) -> Option<String> {
        if self.containers.is_empty() {
            return None;
        }
        let files: Vec<String> = self
            .containers
            .iter()
            .map(|(name, c)| {
                captured_file(
                    &format!("last viewed contents of {name}"),
                    &c.at,
                    c.turn,
                    &format!("{}\n", join_pages(c.pages.iter())),
                )
            })
            .collect();
        Some(files.join("\n"))
    }

    fn capture_inventory(&mut self, screen: &str, now: &str) -> String {
        match menu_page(screen) {
            Some(current) => {
                // Page 1 starts a new look at the inventory, so the pages of
                // an older look must not mix in.
                if current == 1 {
                    self.inventory_pages.clear();
                }
                self.inventory_pages.insert(current, screen.to_string());
                let body = join_pages(self.inventory_pages.values());
                captured_file("last viewed inventory", now, self.turn, &format!("{body}\n"))
            }
            None => {
                self.inventory_pages.clear();
                captured_file("last viewed inventory", now, self.turn, screen)
            }
        }
    }
}

fn join_pages<'a>(pages: impl Iterator<Item = &'a String>) -> String {
    pages
        .map(|p| p.trim_end_matches('\n'))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The current page of a `(n of m)` menu footer.
fn menu_page(text: &str) -> Option<u64> {
    MENU_PAGE.captures(text)?.get(1)?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ingest(
        log: &mut StateLog,
        screen: &str,
        tiles: &[LevelTile],
        rows: usize,
        cols: usize,
        map_obscured: bool,
        now: &str,
    ) -> HashMap<String, String> {
        log.ingest(&ObserveInput {
            screen,
            tiles,
            rows,
            cols,
            map_obscured,
            now,
        })
    }

    fn tile(row: usize, col: usize, ch: char) -> LevelTile {
        LevelTile { row, col, ch }
    }

    fn file<'a>(files: &'a HashMap<String, String>, name: &str) -> &'a str {
        files
            .get(name)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn render_grid_dumps_every_cell_and_strips_trailing_spaces() {
        let text = render_grid(2, 5, &|row, col| match (row, col) {
            (0, 0) => Some('@'),
            (0, 1) => Some(' '),
            (1, 0) => Some('d'),
            _ => Some(' '),
        });
        assert_eq!(text, "@\nd\n");
    }

    #[test]
    fn render_grid_treats_an_empty_cell_as_a_space() {
        assert_eq!(render_grid(1, 3, &|_, _| None), "\n");
    }

    #[test]
    fn render_level_places_glyph_characters_at_their_cells() {
        let text = render_level(&[tile(1, 1, '@'), tile(1, 2, 'd')], 3, 4);
        assert_eq!(text.split('\n').nth(1), Some(" @d"));
    }

    #[test]
    fn normalize_message_drops_a_more_suffix_and_surrounding_space() {
        assert_eq!(
            normalize_message("You hit the orc.  --More--").as_deref(),
            Some("You hit the orc.")
        );
    }

    #[test]
    fn normalize_message_returns_none_for_a_blank_or_more_only_line() {
        assert_eq!(normalize_message("   "), None);
        assert_eq!(normalize_message("--More--"), None);
    }

    #[test]
    fn message_log_skips_a_consecutive_duplicate() {
        let mut log = MessageLog::default();
        assert!(log.push_from_topline("You hit the orc."));
        assert!(!log.push_from_topline("You hit the orc."));
        assert_eq!(log.render(), "You hit the orc.\n");
    }

    #[test]
    fn message_log_keeps_the_newest_1000_messages() {
        let mut log = MessageLog::default();
        for i in 0..MESSAGE_LIMIT + 5 {
            log.push_from_topline(&format!("msg {i}"));
        }
        let rendered = log.render();
        let lines: Vec<&str> = rendered.trim_end().split('\n').collect();
        assert_eq!(lines.len(), MESSAGE_LIMIT);
        assert_eq!(lines[0], "msg 5");
        assert_eq!(lines[lines.len() - 1], format!("msg {}", MESSAGE_LIMIT + 4));
    }

    #[test]
    fn classify_detects_a_dungeon_overview() {
        let text = [
            "The Dungeons of Doom: levels 1 to 4",
            "Level 1:",
            "Level 2: <- You are here.",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Overview);
    }

    #[test]
    fn classify_detects_an_inventory_listing() {
        let text = [
            "a - a +1 long sword (weapon in hand)",
            "b - an uncursed +0 leather armor (being worn)",
            "$ - 42 gold pieces",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Inventory);
    }

    #[test]
    fn classify_does_not_treat_a_pickup_menu_as_inventory() {
        let text = ["Pick up what?", "a - a dagger", "b - a food ration"].join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Other);
    }

    #[test]
    fn classify_leaves_an_options_menu_alone() {
        assert_eq!(
            classify_overlay("a - Autopickup\nb - Confirm"),
            OverlayKind::Other
        );
    }

    #[test]
    fn classify_detects_a_real_tty_inventory_page_including_gold_and_worn_items() {
        let text = [
            "$ - 730 gold pieces",
            "Weapons  (')')",
            "a - an uncursed +4 dwarvish spear (in right hand)",
            "b - an uncursed +0 dagger",
            "Armor  ('[')",
            "c - an uncursed +3 small shield (being worn)",
            "(1 of 2)",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Inventory);
    }

    #[test]
    fn classify_detects_a_container_contents_window() {
        // From end.c container_contents(): heading, blank line, items with two
        // leading spaces, and a --More-- prompt even when everything fits.
        let text = [
            "Contents of the bag called bag of holding:",
            "",
            "  6106 gold pieces",
            "  3 uncursed C-rations",
            "  an uncursed candy bar",
            "Dlvl:3 T:12829                --More--",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Container);
    }

    #[test]
    fn classify_does_not_treat_a_take_out_menu_as_inventory() {
        let text = [
            "Take out what?",
            "a - a scroll of light",
            "b - a food ration",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Other);
    }

    #[test]
    fn classify_detects_a_real_tty_dungeon_overview() {
        let text = [
            "The Dungeons of Doom: levels 1 to 4",
            "Level 1: A fountain, a grave.",
            "Level 2: A general store, some altars, a fountain. Stairs down to The Gnomish Mines.",
            "Level 3: A general store.",
            "Level 4: <- You are here.",
            "The Gnomish Mines:",
            "Level 3:",
            "(end)",
        ]
        .join("\n");
        assert_eq!(classify_overlay(&text), OverlayKind::Overview);
    }

    #[test]
    fn captured_file_prefixes_a_timestamp_and_a_freshness_note() {
        let out = captured_file(
            "last viewed inventory",
            "2026-08-13T03:00:00.000Z",
            Some(12),
            "a - a dagger\n",
        );
        assert!(out.starts_with("Captured: 2026-08-13T03:00:00.000Z\n"));
        assert!(out.contains("last viewed inventory"));
        assert!(out.contains("a - a dagger"));
    }

    #[test]
    fn readme_names_every_state_file() {
        let text = readme_text();
        for name in [
            "screen.txt",
            "level.txt",
            "messages.txt",
            "inventory.txt",
            "dungeon.txt",
        ] {
            assert!(text.contains(name), "{name}");
        }
    }

    #[test]
    fn writes_the_live_screen_and_a_new_topline_message() {
        let mut log = StateLog::new();
        let files = ingest(
            &mut log,
            "You hit the orc.\n....@...\nDlvl:1",
            &[],
            3,
            16,
            false,
            "2026-08-13T03:00:00.000Z",
        );
        assert!(file(&files, "screen.txt").contains("You hit the orc."));
        assert!(file(&files, "messages.txt").ends_with("\n\nYou hit the orc.\n"));
    }

    #[test]
    fn does_not_treat_a_covering_menu_as_a_topline_message() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "You hit the orc.\n @ \nDlvl:1",
            &[tile(1, 1, '@')],
            3,
            20,
            false,
            "2026-08-13T03:00:00.000Z",
        );
        let covered = ingest(
            &mut log,
            "a - a +1 long sword (weapon in hand)\nb - a food ration\n",
            &[],
            3,
            40,
            true,
            "2026-08-13T03:00:01.000Z",
        );
        assert!(file(&covered, "messages.txt").ends_with("\n\nYou hit the orc.\n"));
        assert!(!file(&covered, "messages.txt").contains("long sword"));
    }

    #[test]
    fn keeps_the_last_level_while_a_menu_covers_the_map() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "\n @ \n",
            &[tile(1, 1, '@')],
            3,
            4,
            false,
            "2026-08-13T03:00:00.000Z",
        );
        let covered = ingest(
            &mut log,
            "a - a +1 long sword (weapon in hand)\nb - a food ration\n",
            &[],
            3,
            40,
            true,
            "2026-08-13T03:00:01.000Z",
        );
        assert!(file(&covered, "level.txt").contains('@'));
        assert!(file(&covered, "inventory.txt").contains("a - a +1 long sword"));
        assert!(file(&covered, "inventory.txt").contains("Captured: 2026-08-13T03:00:01.000Z"));
    }

    #[test]
    fn captures_inventory_from_the_screen_even_when_the_map_is_not_marked_obscured() {
        // tty menus keep the map on the right, and object glyphs in the menu
        // used to stop mapObscured from firing. The text is still on screen.
        let mut log = StateLog::new();
        let screen = [
            "$ - 730 gold pieces",
            "a - an uncursed +4 dwarvish spear (in right hand)",
            "c - an uncursed +3 small shield (being worn)",
            "(1 of 2)",
        ]
        .join("\n");
        let files = ingest(
            &mut log,
            &screen,
            &[tile(1, 40, '|')],
            5,
            80,
            false,
            "2026-08-13T04:00:00.000Z",
        );
        assert!(file(&files, "inventory.txt").contains("dwarvish spear"));
        assert!(!files.contains_key("level.txt"));
    }

    #[test]
    fn captures_an_overview_from_the_screen_even_when_the_map_is_not_marked_obscured() {
        let mut log = StateLog::new();
        let screen = [
            "The Dungeons of Doom: levels 1 to 4",
            "Level 4: <- You are here.",
            "(end)",
        ]
        .join("\n");
        let files = ingest(
            &mut log,
            &screen,
            &[tile(8, 10, '.')],
            12,
            80,
            false,
            "2026-08-13T04:00:00.000Z",
        );
        assert!(file(&files, "dungeon.txt").contains("You are here"));
    }

    #[test]
    fn joins_successive_inventory_pages() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            &["$ - 730 gold pieces", "a - a dagger", "(1 of 2)"].join("\n"),
            &[],
            4,
            40,
            false,
            "2026-08-13T04:00:00.000Z",
        );
        let files = ingest(
            &mut log,
            &[
                "s - an uncursed wand of magic missile",
                "k - a key",
                "(2 of 2)",
            ]
            .join("\n"),
            &[],
            4,
            40,
            false,
            "2026-08-13T04:00:01.000Z",
        );
        assert!(file(&files, "inventory.txt").contains("gold pieces"));
        assert!(file(&files, "inventory.txt").contains("wand of magic missile"));
    }

    #[test]
    fn captures_container_contents_into_inventory_txt() {
        let mut log = StateLog::new();
        let screen = [
            "Contents of the bag called bag of holding:",
            "",
            "  6106 gold pieces",
            "  an uncursed candy bar",
            "Dlvl:3 T:12829                --More--",
        ]
        .join("\n");
        let files = ingest(
            &mut log,
            &screen,
            &[],
            8,
            80,
            false,
            "2026-08-13T05:00:00.000Z",
        );
        let containers = file(&files, "inventory.txt");
        assert!(containers.contains("bag of holding"));
        assert!(containers.contains("6106 gold pieces"));
        assert!(containers.contains("Captured: 2026-08-13T05:00:00.000Z"));
    }

    #[test]
    fn keeps_the_newest_capture_of_each_container() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "Contents of the bag called bag of holding:\n\n  a lizard corpse\n--More--",
            &[],
            6,
            80,
            false,
            "2026-08-13T05:00:00.000Z",
        );
        ingest(
            &mut log,
            "Contents of the large box:\n\n  a pick-axe\n--More--",
            &[],
            6,
            80,
            false,
            "2026-08-13T05:01:00.000Z",
        );
        let files = ingest(
            &mut log,
            "Contents of the bag called bag of holding:\n\n  an opal ring\n--More--",
            &[],
            6,
            80,
            false,
            "2026-08-13T05:02:00.000Z",
        );
        let containers = file(&files, "inventory.txt");
        assert!(containers.contains("a pick-axe"));
        assert!(containers.contains("an opal ring"));
        assert!(!containers.contains("lizard corpse"));
    }

    #[test]
    fn joins_the_more_pages_of_one_container() {
        // A list taller than the screen clears it: no status lines, items keep
        // their two leading spaces, and the next page starts over with no heading.
        let mut log = StateLog::new();
        ingest(
            &mut log,
            &[
                "Contents of the bag called bag of holding:",
                "",
                "  6106 gold pieces",
                "--More--",
            ]
            .join("\n"),
            &[],
            4,
            80,
            true,
            "2026-08-13T05:00:00.000Z",
        );
        let files = ingest(
            &mut log,
            &[
                "  an uncursed opal ring",
                "  a blessed scroll of earth",
                "--More--",
            ]
            .join("\n"),
            &[],
            4,
            80,
            true,
            "2026-08-13T05:00:01.000Z",
        );
        let containers = file(&files, "inventory.txt");
        assert!(containers.contains("6106 gold pieces"));
        assert!(containers.contains("opal ring"));
    }

    #[test]
    fn does_not_append_the_map_screen_shown_after_the_contents() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            &[
                "Contents of the sack:",
                "",
                "  3 uncursed C-rations",
                "Dlvl:3 T:12829                --More--",
            ]
            .join("\n"),
            &[],
            8,
            80,
            false,
            "2026-08-13T05:00:00.000Z",
        );
        let files = ingest(
            &mut log,
            &["You feel hungry.--More--", "....@...", "Dlvl:3 T:12829"].join("\n"),
            &[],
            3,
            80,
            false,
            "2026-08-13T05:00:01.000Z",
        );
        assert!(!file(&files, "inventory.txt").contains("hungry"));
    }

    #[test]
    fn does_not_treat_the_contents_view_as_a_topline_message_or_a_level() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "You hit the orc.\n @ \nDlvl:1",
            &[tile(1, 1, '@')],
            3,
            20,
            false,
            "2026-08-13T05:00:00.000Z",
        );
        let files = ingest(
            &mut log,
            "Contents of the sack:\n\n  a pick-axe\n--More--",
            &[],
            6,
            80,
            false,
            "2026-08-13T05:00:01.000Z",
        );
        assert!(file(&files, "messages.txt").ends_with("\n\nYou hit the orc.\n"));
        assert!(file(&files, "level.txt").contains('@'));
    }

    #[test]
    fn saves_an_overview_without_clobbering_inventory() {
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "a - a dagger\nb - a potion\n",
            &[],
            3,
            20,
            true,
            "2026-08-13T03:00:00.000Z",
        );
        let next = ingest(
            &mut log,
            "The Dungeons of Doom: levels 1 to 2\nLevel 1: <- You are here.\n",
            &[],
            3,
            40,
            true,
            "2026-08-13T03:01:00.000Z",
        );
        assert!(file(&next, "dungeon.txt").contains("You are here"));
        assert!(file(&next, "inventory.txt").contains("a - a dagger"));
    }

    #[test]
    fn inventory_txt_lists_the_contents_of_each_bag_looked_into() {
        let mut log = StateLog::new();
        ingest(&mut log, "a - a dagger\nb - a bag of holding\n", &[], 3, 40, true, "t1");
        let files = ingest(
            &mut log,
            "Contents of the bag of holding:\n\n  an opal ring\n--More--",
            &[],
            6,
            80,
            false,
            "t2",
        );
        let inventory = file(&files, "inventory.txt");
        assert!(inventory.contains("a - a dagger"));
        assert!(inventory.contains("an opal ring"));
        assert!(!files.contains_key("containers.txt"));
    }

    #[test]
    fn inventory_txt_holds_bag_contents_before_any_inventory_is_seen() {
        let mut log = StateLog::new();
        let files = ingest(&mut log, "Contents of the sack:\n\n  a pick-axe\n--More--", &[], 6, 80, false, "t");
        assert!(file(&files, "inventory.txt").contains("a pick-axe"));
    }

    #[test]
    fn every_file_gives_the_turn_it_was_written_on() {
        let mut log = StateLog::new();
        let files = ingest(
            &mut log,
            "You hit the orc.\n.@.\nLawful HP:10(10)\nDlvl:46 T:37481",
            &[tile(1, 1, '@')],
            4,
            30,
            false,
            "t1",
        );
        for name in ["screen.txt", "level.txt", "messages.txt"] {
            assert!(file(&files, name).starts_with("Turn: 37481\n"), "{name}");
        }

        // A menu can cover the status lines, so a capture takes the last turn
        // seen.
        let files = ingest(&mut log, "a - a dagger\nb - a potion\n", &[], 3, 20, true, "t2");
        assert!(file(&files, "inventory.txt").contains("\nTurn: 37481\n"));
        assert!(file(&files, "screen.txt").starts_with("Turn: 37481\n"));
    }

    #[test]
    fn says_so_when_the_status_shows_no_turn() {
        let mut log = StateLog::new();
        let files = ingest(&mut log, "hi\n.@.\nDlvl:1", &[], 3, 20, false, "t");
        assert!(file(&files, "screen.txt").starts_with("Turn: unknown"));
    }

    #[test]
    fn files_from_snapshot_omits_last_viewed_files_not_yet_seen() {
        let files = files_from_snapshot(LogSnapshot {
            screen: "@\n".into(),
            level: None,
            messages: String::new(),
            inventory: None,
            dungeon: None,
        });
        let expected: HashMap<String, String> = [
            ("README.md", readme_text()),
            ("screen.txt", "@\n"),
            ("messages.txt", ""),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(files, expected);
    }

    #[test]
    fn every_file_it_makes_is_one_the_writer_allows() {
        // The writer refuses unknown names, so a name typo here would drop a
        // file without a trace at run time.
        let mut log = StateLog::new();
        ingest(
            &mut log,
            "a - a dagger\nb - a potion\n",
            &[],
            3,
            20,
            true,
            "t",
        );
        ingest(&mut log, "The Dungeons of Doom:\n", &[], 3, 20, true, "t");
        ingest(
            &mut log,
            "Contents of the sack:\n\n  a pick-axe\n--More--",
            &[],
            3,
            20,
            true,
            "t",
        );
        let files = ingest(&mut log, "hi\n.@.\nDlvl:1", &[], 3, 20, false, "t");
        // containers.txt is listed only so that a copy left by an older
        // version is deleted.
        assert_eq!(files.len(), super::super::STATE_FILENAMES.len() - 1);
        for name in files.keys() {
            assert!(super::super::is_allowed_name(name), "{name}");
        }
    }
}
