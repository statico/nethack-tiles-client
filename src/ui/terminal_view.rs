//! The terminal and its tile layer.
//!
//! The emulator holds the screen. The view draws it as text on a cell grid,
//! then draws the tile layer over it as one image. The text and the tiles
//! must use the same grid, so the text gets the letter spacing that makes
//! the font's advance equal the cell width.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::sync::mpsc;

use rune::{El, Family, ImageFilter, Key, KeyEvent, Pixels, Span, TextStyle, el, memo, rich, text};

use crate::demux::StreamItem;
use crate::glyph::NetHackVersion;
use crate::overlay::paint::{OverlayTarget, paint};
use crate::overlay::player::StreamPlayer;
use crate::profiles::Profile;
use crate::statelog::snapshot::{LevelTile, ObserveInput, StateLog, render_grid};
use crate::term::emulator::{CellStyle, Emulator, TermColor};
use crate::term::keys::{self, KeyInput};
use crate::term::size::{TermSize, clamp_size, fit};
use crate::ui::model::{
    CellMetrics, Debounce, ResizeSettle, STATE_LOG_DEBOUNCE_S, SheetMismatch, fitting_cell, font_px, sheet_mismatch,
};
use crate::ui::theme::c;
use crate::ui::tile_icon::Sheet;
use crate::ui::tile_layer::composite;

/// The theme of the web app's xterm.js, so the game looks the same.
pub const BACKGROUND: u32 = 0x0d1416;
pub const FOREGROUND: u32 = 0xcfc9b8;
pub const CURSOR: u32 = 0xffb642;
pub const ANSI: [u32; 16] = [
    0x0d1416, 0xc33b3b, 0x3f9e4d, 0xc98a2b, 0x3b6fc3, 0xa552b5, 0x2f979b, 0xb8b2a2, //
    0x476c6c, 0xff5555, 0x5ddb6d, 0xffb642, 0x6fa2ff, 0xd77bea, 0x4fd6da, 0xf2ece0,
];

/// The colour of a palette entry. 16-255 are xterm's cube and grey ramp.
pub fn palette(n: u8) -> u32 {
    match n {
        0..=15 => ANSI[n as usize],
        16..=231 => {
            let i = n as u32 - 16;
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36) << 16) | (level(i / 6 % 6) << 8) | level(i % 6)
        }
        _ => {
            let v = 8 + (n as u32 - 232) * 10;
            (v << 16) | (v << 8) | v
        }
    }
}

/// The foreground and background a cell is painted in, as `0xrrggbb`.
pub fn cell_colors(style: CellStyle) -> (u32, u32) {
    let rgb = |c: TermColor, default: u32| match c {
        TermColor::Default => default,
        TermColor::Indexed(n) => palette(n),
        TermColor::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
    };
    let (fg, bg) = (rgb(style.fg, FOREGROUND), rgb(style.bg, BACKGROUND));
    if style.inverse { (bg, fg) } else { (fg, bg) }
}

/// The family for a CSS font stack. Rune takes a `&'static str`, so each
/// stack is leaked once. There are only as many as the player picks.
fn family(stack: &str) -> Family {
    static STACKS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut stacks = STACKS.lock().unwrap();
    let s = match stacks.iter().find(|s| **s == stack) {
        Some(s) => *s,
        None => {
            let s: &'static str = Box::leak(stack.to_string().into_boxed_str());
            stacks.push(s);
            s
        }
    };
    // A stack with no family installed falls back to the sans slot, which is
    // the bundled PT Mono.
    Family::Named(s)
}

/// Measures the cell for `profile` at `scale` device pixels per point.
pub fn measure_cell(profile: &Profile, scale: f32) -> CellMetrics {
    measure_cell_at(profile, font_px(profile), scale)
}

/// Measures the cell for `profile` with the font at `size` points. The
/// letter spacing shrinks with the font, so the cell, and the tile drawn in
/// it, keeps its shape.
fn measure_cell_at(profile: &Profile, size: f32, scale: f32) -> CellMetrics {
    let style = TextStyle::new(size, 400.0).family(family(&profile.font_family));
    // Ten glyphs, so the advance has the precision the layout uses.
    let advance = rune::text::measure("0000000000", &[], style, None).0 / 10.0;
    let spacing = profile.letter_spacing * size / font_px(profile);
    CellMetrics::new(size, advance, profile.line_height, spacing, scale)
}

/// The state log for one session. The files go to a worker thread, so the
/// disk never holds up a frame.
struct LogSink {
    log: StateLog,
    pending: Debounce<HashMap<String, String>>,
    out: mpsc::Sender<HashMap<String, String>>,
}

impl LogSink {
    fn start(dir: String) -> Self {
        let (out, rx) = mpsc::channel::<HashMap<String, String>>();
        std::thread::spawn(move || {
            // The loop ends when the session drops the sender.
            for files in rx {
                if let Err(e) = crate::statelog::write_files(std::path::Path::new(&dir), &files) {
                    log::warn!("state log write failed: {e}");
                }
            }
        });
        LogSink { log: StateLog::new(), pending: Debounce::default(), out }
    }
}

/// Everything about the terminal of the game in progress.
pub struct TermView {
    pub emu: Emulator,
    pub player: StreamPlayer,
    pub metrics: CellMetrics,
    family: Family,
    scale: f32,
    /// The profile the display settings come from. `metrics` follows them,
    /// except that the font shrinks when the window is too small for them.
    display: Profile,
    /// The size of the area the terminal fits into, once laid out.
    area: Option<(f32, f32)>,
    pub resize: ResizeSettle,
    /// The tile layer. One image for the whole screen.
    pub layer: Pixels,
    /// What the layer was last painted with. Anything new repaints it.
    painted: Option<PaintKey>,
    dirty: bool,
    /// The tiles on the layer at the last paint.
    pub drawn: u32,
    log: Option<LogSink>,
    /// Set until the view first lays out, to give the terminal the keyboard.
    pub wants_focus: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct PaintKey {
    sheet: String,
    pixel_perfect: bool,
    metrics: CellMetrics,
    scale: f32,
    size: (usize, usize),
}

impl TermView {
    /// The terminal for a new session of `cols` x `rows`. The state log is
    /// read from the profile once, here: a change during the game applies
    /// to the next one, as in the web app.
    pub fn new(profile: &Profile, metrics: CellMetrics, scale: f32, size: TermSize) -> Self {
        let log = (profile.state_log_enabled && !profile.state_log_directory.is_empty())
            .then(|| LogSink::start(profile.state_log_directory.clone()));
        TermView {
            emu: Emulator::new(size.cols as usize, size.rows as usize),
            player: StreamPlayer::new(),
            metrics,
            family: family(&profile.font_family),
            scale,
            display: profile.clone(),
            area: None,
            resize: ResizeSettle::started_at(size),
            layer: Pixels::new(),
            painted: None,
            dirty: true,
            drawn: 0,
            log,
            wants_focus: true,
        }
    }

    /// Plays a batch from the server. Returns what the terminal must send
    /// back, the answers to queries.
    pub fn feed(&mut self, items: &[StreamItem], version: NetHackVersion, now: f64) -> Vec<u8> {
        let dirty = &mut self.dirty;
        let log = &mut self.log;
        // The order matters: drop the tiles that no longer hold, then paint,
        // then take the snapshot that the painted screen matches.
        self.player.feed(&mut self.emu, items, version, |player, emu| {
            player.grid.prune(|r, c| Some(emu.read_cell(c, r)));
            *dirty = true;
            if let Some(sink) = log {
                let (cols, rows) = emu.size();
                let screen = render_grid(rows, cols, &|r: usize, c: usize| Some(emu.read_cell(c, r)));
                let tiles: Vec<LevelTile> =
                    player.grid.entries().map(|t| LevelTile { row: t.row, col: t.col, ch: t.ch }).collect();
                let now_text = iso_now();
                let files = sink.log.ingest(&ObserveInput {
                    screen: &screen,
                    tiles: &tiles,
                    rows,
                    cols,
                    map_obscured: player.map_obscured(),
                    now: &now_text,
                });
                sink.pending.push(now, STATE_LOG_DEBOUNCE_S, files);
            }
        });
        self.emu.take_replies()
    }

    /// Sends the state-log files once the screen has been still long
    /// enough, or at once when `flush` is set, at the end of a session.
    pub fn write_log(&mut self, now: f64, flush: bool) {
        let Some(sink) = &mut self.log else { return };
        let files = if flush { sink.pending.flush() } else { sink.pending.take_due(now) };
        if let Some(files) = files {
            let _ = sink.out.send(files);
        }
    }

    pub fn log_deadline(&self) -> Option<f64> {
        self.log.as_ref().and_then(|sink| sink.pending.deadline())
    }

    /// The player changed the display settings, or the window moved to a
    /// screen of another scale.
    pub fn set_display(&mut self, profile: &Profile, scale: f32, now: f64) {
        self.family = family(&profile.font_family);
        self.metrics = measure_cell(profile, scale);
        self.scale = scale;
        self.display = profile.clone();
        self.refit(now);
    }

    /// The terminal area was laid out at `w` x `h` points.
    pub fn set_area(&mut self, w: f32, h: f32, scale: f32, profile: &Profile, now: f64) {
        self.area = Some((w, h));
        if scale != self.scale {
            self.set_display(profile, scale, now);
        } else {
            self.refit(now);
        }
    }

    /// Fits the grid to the area. The emulator takes the new size at once,
    /// so the screen never draws at the wrong size. The game hears of it
    /// only when the layout settles.
    fn refit(&mut self, now: f64) {
        let Some((w, h)) = self.area else { return };
        let (p, scale) = (&self.display, self.scale);
        self.metrics = fitting_cell(font_px(p), w, h, |px| measure_cell_at(p, px, scale));
        let size = clamp_size(fit(w, h, self.metrics.width, self.metrics.height));
        let (cols, rows) = self.emu.size();
        if (size.cols as usize, size.rows as usize) != (cols, rows) {
            self.emu.resize(size.cols as usize, size.rows as usize);
        }
        self.resize.push(now, size);
        // The cell geometry moved, so every tile's pixel rect is wrong.
        let emu = &self.emu;
        self.player.grid.resolve(|r, c| Some(emu.read_cell(c, r)));
        self.dirty = true;
    }

    /// Paints the tile layer if anything changed since the last paint.
    /// Returns the mismatch when the sheet is plainly the wrong one.
    pub fn paint(&mut self, sheet: Option<(&str, &Sheet)>, pixel_perfect: bool) -> Option<SheetMismatch> {
        let (id, sheet) = sheet?;
        let key = PaintKey {
            sheet: id.to_string(),
            pixel_perfect,
            metrics: self.metrics,
            scale: self.scale,
            size: self.emu.size(),
        };
        if !self.dirty && self.painted.as_ref() == Some(&key) {
            return None;
        }
        self.dirty = false;
        self.painted = Some(key);
        let (cols, rows) = self.emu.size();
        let m = self.metrics;
        let (w, h) = (cols as f32 * m.width, rows as f32 * m.height);
        let target = OverlayTarget {
            manifest: sheet.tileset.manifest(),
            cell_width: m.width,
            cell_height: m.height,
            width_px: w,
            height_px: h,
            pixel_perfect,
        };
        let (col, row) = self.emu.cursor();
        let (ops, report) = paint(&target, self.player.grid.entries(), Some((row, col)));
        let (dw, dh) = ((w * self.scale).round() as u32, (h * self.scale).round() as u32);
        let rgba = composite(&ops, sheet.tileset.image(), self.scale, dw.max(1), dh.max(1));
        self.layer.set(dw.max(1), dh.max(1), rgba);
        self.drawn = report.drawn;
        sheet_mismatch(&report, sheet.tileset.manifest())
    }

    /// The screen: cell backgrounds, text, cursor, then the tiles.
    pub fn view(&self, tiles: bool) -> El {
        let (cols, rows) = self.emu.size();
        let m = self.metrics;
        let (w, h) = (cols as f32 * m.width, rows as f32 * m.height);
        let style = TextStyle::new(m.font_size, 400.0).family(self.family).lh(m.height).tracking(m.tracking);
        // A terminal changes in place: the cursor jumps and text replaces
        // text. Rune animates commits made from a key handler, which would
        // make the cursor glide and rows fade, so everything here lands at once.
        let mut screen = el().size(w, h).clip_rounded(0.0).instant_changes();
        for r in 0..rows {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            (cols, m.width.to_bits(), m.height.to_bits(), m.tracking.to_bits(), m.font_size.to_bits()).hash(&mut hash);
            self.family.hash(&mut hash);
            for col in 0..cols {
                (self.emu.read_cell(col, r), cell_colors(self.emu.style(col, r))).hash(&mut hash);
            }
            let row = memo(format!("term-row-{r}"), hash.finish(), || self.row(r, style));
            screen = screen.child(row.absolute(0.0, r as f32 * m.height));
        }
        let (cc, cr) = self.emu.cursor();
        if self.emu.cursor_visible() && cc < cols && cr < rows {
            let (x, y) = (cc as f32 * m.width, cr as f32 * m.height);
            screen = screen.child(el().key("term-cursor").absolute(x, y).size(m.width, m.height).fill(c(CURSOR)));
            let ch = self.emu.read_cell(cc, cr);
            if ch != ' ' {
                screen = screen.child(glyph(ch, x, style, m, BACKGROUND).absolute(x, y));
            }
        }
        // The input method needs a caret, even where the game hides the cursor.
        let (x, y) = (cc.min(cols.saturating_sub(1)) as f32 * m.width, cr.min(rows.saturating_sub(1)) as f32 * m.height);
        screen = screen.child(el().absolute(x, y).size(m.width, m.height).ime_cursor().ime_option_as_alt(true));
        if tiles {
            screen = screen.child(el().absolute(0.0, 0.0).size(w, h).pixels(&self.layer).image_filter(ImageFilter::Nearest));
        }
        screen
    }

    /// The pieces of row `r` that carry ink, in the order they are drawn.
    /// ASCII goes out as runs of text with a colour per stretch. Anything
    /// else is a run of its own at its cell, because a fallback font has its
    /// own advance and would push the rest of the row off the grid.
    pub fn runs(&self, r: usize) -> Vec<Run> {
        let (cols, _) = self.emu.size();
        let cells: Vec<(char, u32)> =
            (0..cols).map(|col| (self.emu.read_cell(col, r), cell_colors(self.emu.style(col, r)).0)).collect();
        let mut out = Vec::new();
        let mut col = 0;
        while col < cols {
            let (ch, fg) = cells[col];
            if !ch.is_ascii() {
                out.push(Run { col, text: ch.to_string(), colors: vec![(0, 1, fg)] });
                col += 1;
                continue;
            }
            let start = col;
            while col < cols && cells[col].0.is_ascii() {
                col += 1;
            }
            // The spaces at the ends of a stretch draw nothing.
            let run = &cells[start..col];
            let Some(first) = run.iter().position(|c| c.0 != ' ') else { continue };
            let last = run.iter().rposition(|c| c.0 != ' ').unwrap();
            let run = &run[first..=last];
            let mut colors = Vec::new();
            let mut i = 0;
            while i < run.len() {
                let j = run[i..].iter().position(|c| c.1 != run[i].1).map_or(run.len(), |k| i + k);
                colors.push((i, j, run[i].1));
                i = j;
            }
            out.push(Run { col: start + first, text: run.iter().map(|c| c.0).collect(), colors });
        }
        out
    }

    fn row(&self, r: usize, style: TextStyle) -> El {
        let (cols, _) = self.emu.size();
        let m = self.metrics;
        let mut out = el().size(cols as f32 * m.width, m.height);
        // Backgrounds, as one rect for each run of a colour.
        let bgs: Vec<u32> = (0..cols).map(|col| cell_colors(self.emu.style(col, r)).1).collect();
        let mut col = 0;
        while col < cols {
            let start = col;
            while col < cols && bgs[col] == bgs[start] {
                col += 1;
            }
            if bgs[start] != BACKGROUND {
                out = out.child(
                    el().absolute(start as f32 * m.width, 0.0)
                        .size((col - start) as f32 * m.width, m.height)
                        .fill(c(bgs[start])),
                );
            }
        }
        for run in self.runs(r) {
            let x = run.col as f32 * m.width;
            let ch = run.text.chars().next().unwrap_or(' ');
            out = out.child(if ch.is_ascii() {
                let spans = run.colors.iter().map(|&(a, b, fg)| Span::new(a, b).color(c(fg))).collect();
                let w = (run.text.len() + 1) as f32 * m.width;
                rich(run.text, spans).font(style).nowrap().absolute(x, 0.0).w(w)
            } else {
                glyph(ch, x, style, m, run.colors[0].2)
            });
        }
        out
    }
}

/// A stretch of a row drawn as one piece. `colors` holds the foreground of
/// each part, as character ranges into `text`.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub col: usize,
    pub text: String,
    pub colors: Vec<(usize, usize, u32)>,
}

/// One character in its cell, for the characters that are not ASCII. Box
/// lines are drawn, not set in a font, as xterm.js does: a font's lines
/// stop short of the cell edge when the row is taller than the font, and a
/// wall then breaks into dashes.
fn glyph(ch: char, x: f32, style: TextStyle, m: CellMetrics, fg: u32) -> El {
    if let Some(arms) = box_arms(ch) {
        return box_lines(arms, x, m, fg);
    }
    text(ch.to_string()).font(style).color(c(fg)).nowrap().absolute(x, 0.0).w(2.0 * m.width)
}

/// The arms of a box-drawing character: up, right, down, left, and whether
/// they are heavy. Double lines are drawn as heavy ones.
fn box_arms(ch: char) -> Option<([bool; 4], bool)> {
    let (arms, heavy) = match ch {
        '─' => ([false, true, false, true], false),
        '│' => ([true, false, true, false], false),
        '┌' => ([false, true, true, false], false),
        '┐' => ([false, false, true, true], false),
        '└' => ([true, true, false, false], false),
        '┘' => ([true, false, false, true], false),
        '├' => ([true, true, true, false], false),
        '┤' => ([true, false, true, true], false),
        '┬' => ([false, true, true, true], false),
        '┴' => ([true, true, false, true], false),
        '┼' => ([true, true, true, true], false),
        '━' | '═' => ([false, true, false, true], true),
        '┃' | '║' => ([true, false, true, false], true),
        '┏' | '╔' => ([false, true, true, false], true),
        '┓' | '╗' => ([false, false, true, true], true),
        '┗' | '╚' => ([true, true, false, false], true),
        '┛' | '╝' => ([true, false, false, true], true),
        '┣' | '╠' => ([true, true, true, false], true),
        '┫' | '╣' => ([true, false, true, true], true),
        '┳' | '╦' => ([false, true, true, true], true),
        '┻' | '╩' => ([true, true, false, true], true),
        '╋' | '╬' => ([true, true, true, true], true),
        _ => return None,
    };
    Some((arms, heavy))
}

fn box_lines((arms, heavy): ([bool; 4], bool), x: f32, m: CellMetrics, fg: u32) -> El {
    let t = if heavy { 2.0 } else { 1.0 };
    let (cx, cy) = ((m.width / 2.0 - t / 2.0).floor(), (m.height / 2.0 - t / 2.0).floor());
    let mut out = el().absolute(x, 0.0).size(m.width, m.height);
    let line = |l: f32, top: f32, w: f32, h: f32| el().absolute(l, top).size(w, h).fill(c(fg));
    let [up, right, down, left] = arms;
    if up {
        out = out.child(line(cx, 0.0, t, cy + t));
    }
    if down {
        out = out.child(line(cx, cy, t, m.height - cy));
    }
    if left {
        out = out.child(line(0.0, cy, cx + t, t));
    }
    if right {
        out = out.child(line(cx, cy, m.width - cx, t));
    }
    out
}

/// What a key press sends, as the web app's xterm.js sent it. `mac` picks
/// what Cmd and Ctrl mean.
pub fn key_bytes(ev: &KeyEvent, physical: Option<&str>, mac: bool, app_cursor: bool) -> Vec<u8> {
    let named = key_code(&ev.key);
    let code = physical.map(str::to_string).or(named).unwrap_or_default();
    let text = match &ev.key {
        Key::Text(t) => Some(t.as_str()),
        _ => None,
    };
    let m = ev.mods;
    let mods = if mac {
        keys::Mods { alt: m.alt, ctrl: m.ctrl, meta: m.cmd || m.logo, shift: m.shift }
    } else {
        keys::Mods { alt: m.alt, ctrl: m.ctrl || m.cmd, meta: m.logo, shift: m.shift }
    };
    keys::encode_key(&KeyInput { code: &code, text, mods }, app_cursor)
}

/// Whether a key is Ctrl+R, which redraws the screen from anywhere.
pub fn is_redraw(ev: &KeyEvent, physical: Option<&str>, mac: bool) -> bool {
    let code = physical.map(str::to_string).or(key_code(&ev.key)).unwrap_or_default();
    let m = ev.mods;
    let ctrl = if mac { m.ctrl } else { m.ctrl || m.cmd };
    let meta = if mac { m.cmd || m.logo } else { m.logo };
    keys::is_redraw_chord(&KeyInput { code: &code, text: None, mods: keys::Mods { alt: m.alt, ctrl, meta, shift: m.shift } })
}

/// The web key code for a key with no physical key, as in a script.
fn key_code(key: &Key) -> Option<String> {
    let named = match key {
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Insert => "Insert",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Function(n) => return Some(format!("F{n}")),
        Key::Text(t) => return char_code(t.chars().next()?),
        Key::Command(ch) => return char_code(*ch),
        _ => return None,
    };
    Some(named.to_string())
}

fn char_code(ch: char) -> Option<String> {
    match ch {
        'a'..='z' | 'A'..='Z' => Some(format!("Key{}", ch.to_ascii_uppercase())),
        '0'..='9' => Some(format!("Digit{ch}")),
        ' ' => Some("Space".into()),
        _ => None,
    }
}

/// The time now in ISO 8601, UTC, as JavaScript's `toISOString` gives it.
fn iso_now() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    iso_from_ms(ms)
}

fn iso_from_ms(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    let (h, mi, s, milli) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key(key: Key, f: impl FnOnce(&mut Mods)) -> KeyEvent {
        let mut mods = Mods::default();
        f(&mut mods);
        KeyEvent { key, mods }
    }

    #[test]
    fn option_letter_is_the_meta_byte() {
        let ev = key(Key::Text("l".into()), |m| m.alt = true);
        assert_eq!(key_bytes(&ev, Some("KeyL"), true, false), vec![0xec]);
    }

    #[test]
    fn plain_keys_send_what_a_terminal_sends() {
        assert_eq!(key_bytes(&key(Key::Text("k".into()), |_| ()), Some("KeyK"), true, false), b"k");
        assert_eq!(key_bytes(&key(Key::Enter, |_| ()), None, true, false), b"\r");
        assert_eq!(key_bytes(&key(Key::Up, |_| ()), None, true, true), b"\x1bOA");
        assert_eq!(key_bytes(&key(Key::Text(" ".into()), |_| ()), None, true, false), b" ");
    }

    #[test]
    fn ctrl_letters_are_control_codes_on_each_platform() {
        let mac = key(Key::Text("d".into()), |m| m.ctrl = true);
        assert_eq!(key_bytes(&mac, Some("KeyD"), true, false), vec![0x04]);
        let other = key(Key::Command('d'), |m| m.cmd = true);
        assert_eq!(key_bytes(&other, Some("KeyD"), false, false), vec![0x04]);
    }

    #[test]
    fn cmd_chords_belong_to_the_app_on_a_mac() {
        let ev = key(Key::Command('q'), |m| m.cmd = true);
        assert!(key_bytes(&ev, Some("KeyQ"), true, false).is_empty());
    }

    #[test]
    fn ctrl_r_is_the_redraw_chord() {
        assert!(is_redraw(&key(Key::Text("r".into()), |m| m.ctrl = true), Some("KeyR"), true));
        assert!(is_redraw(&key(Key::Command('r'), |m| m.cmd = true), None, false));
        assert!(!is_redraw(&key(Key::Command('r'), |m| m.cmd = true), None, true));
    }

    #[test]
    fn colours_follow_the_theme_and_inverse_swaps_them() {
        let style = |fg, bg, inverse| CellStyle { fg, bg, bold: false, inverse, underline: false };
        assert_eq!(cell_colors(style(TermColor::Default, TermColor::Default, false)), (FOREGROUND, BACKGROUND));
        assert_eq!(cell_colors(style(TermColor::Indexed(9), TermColor::Default, false)), (0xff5555, BACKGROUND));
        assert_eq!(cell_colors(style(TermColor::Default, TermColor::Default, true)), (BACKGROUND, FOREGROUND));
        assert_eq!(palette(196), 0xff0000);
        assert_eq!(palette(244), 0x808080);
    }

    #[test]
    fn iso_time_matches_javascript() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
    }

    #[test]
    fn box_lines_have_arms() {
        assert_eq!(box_arms('┌'), Some(([false, true, true, false], false)));
        assert_eq!(box_arms('═'), Some(([false, true, false, true], true)));
        assert_eq!(box_arms('·'), None);
    }
}
