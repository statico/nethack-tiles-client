//! The view logic of the UI, with no Rune in it.
//!
//! Each rule here was a line in the React app. It lives apart from the
//! screens so that a unit test can hold it, and so that the terminal view
//! (chunk D2) can use the play state without the screens.

use crate::controller::Status;
use crate::glyph::NetHackVersion;
use crate::overlay::paint::PaintReport;
use crate::profiles::{Profile, Transport};
use crate::term::size::{TermSize, fit, same_size};
use crate::tileset::TilesetManifest;

/// How long to wait for tile codes before the play screen suggests the
/// `.nethackrc` fix. A login and a game menu take a while, and a hint that
/// shows during them is noise.
pub const TILEDATA_GRACE_S: f64 = 40.0;

/// How long the setup check waits for typing to stop. Each check reads the
/// whole NetHack binary.
pub const SETUP_CHECK_DEBOUNCE_S: f64 = 0.4;

/// How long display changes settle before the profile is written. A slider
/// sends values all the time while it moves, and each save is a disk write.
pub const DISPLAY_SAVE_DEBOUNCE_S: f64 = 0.6;

/// The font stack a new profile gets. Profiles on disk hold CSS-style stacks,
/// so this one keeps that form.
pub const DEFAULT_FONT: &str = "Menlo, DejaVu Sans Mono, Consolas, monospace";

/// Tile indices the chrome draws. They use 3.6.7 numbering, so the chrome
/// always cuts them from the 3.6.7 sheet, whatever the game uses.
pub mod tiles {
    pub const VALKYRIE: u32 = 348;
    pub const LITTLE_DOG: u32 = 16;
    pub const OPEN_DOOR: u32 = 863;
    pub const STAIRCASE_DOWN: u32 = 874;
    pub const FOUNTAIN: u32 = 881;
    pub const CORRIDOR: u32 = 871;
    pub const VERTICAL_WALL: u32 = 851;
    pub const HORIZONTAL_WALL: u32 = 852;

    /// The corridor strip on the server list, left to right.
    pub const STRIP: [u32; 8] = [
        VERTICAL_WALL,
        CORRIDOR,
        LITTLE_DOG,
        VALKYRIE,
        OPEN_DOOR,
        STAIRCASE_DOWN,
        FOUNTAIN,
        HORIZONTAL_WALL,
    ];
}

/// One line about the connection, for the play bar.
pub fn status_line(status: Option<&Status>) -> String {
    match status {
        None => String::new(),
        Some(Status::Connecting(to)) => format!("Connecting to {to}"),
        Some(Status::Connected(to)) => format!("Connected to {to}"),
        Some(Status::Info(text)) | Some(Status::Error(text)) => text.clone(),
        Some(Status::Closed(None)) => "Disconnected".into(),
        Some(Status::Closed(Some(why))) => format!("Disconnected: {why}"),
    }
}

/// A blank SSH profile for "Add server". `now_ms` makes the id: two profiles
/// made in one millisecond cannot happen by hand.
pub fn new_profile(tileset_id: &str, now_ms: u64) -> Profile {
    Profile {
        transport: Transport::Ssh,
        port: 22,
        ssh_user: "nethack".into(),
        version: NetHackVersion::V36,
        tileset_id: tileset_id.into(),
        font_family: DEFAULT_FONT.into(),
        font_size: 16,
        scale: 1.0,
        line_height: 1.0,
        letter_spacing: 0.0,
        pixel_perfect: false,
        state_log_enabled: false,
        state_log_directory: String::new(),
        ..Profile::new(format!("profile-{}", base36(now_ms)), "")
    }
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// The name a server row shows. A profile can have no name.
pub fn server_name(p: &Profile) -> String {
    [&p.name, &p.host]
        .into_iter()
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "This computer".into())
}

/// Where a server row says the game runs.
pub fn server_where(p: &Profile) -> String {
    match p.transport {
        Transport::Local if p.command.is_empty() => "NetHack on this computer".into(),
        Transport::Local => p.command.clone(),
        Transport::Ssh if p.port == 22 => format!("{}@{}", p.ssh_user, p.host),
        Transport::Ssh => format!("{}@{}:{}", p.ssh_user, p.host, p.port),
    }
}

/// The short version tag on a server row.
pub fn version_tag(v: NetHackVersion) -> &'static str {
    match v {
        NetHackVersion::V36 => "3.6",
        NetHackVersion::V50 => "5.0",
    }
}

/// The label of a version in the version picker.
pub fn version_label(v: NetHackVersion) -> &'static str {
    match v {
        NetHackVersion::V36 => "3.6.x",
        NetHackVersion::V50 => "5.0 / 3.7",
    }
}

/// Changes the version of a draft. Every tile index moves with the version,
/// so the tileset follows it to a sheet built for that version, if one exists.
pub fn set_version(draft: &mut Profile, version: NetHackVersion, sheets: &[TilesetManifest]) {
    draft.version = version;
    if let Some(sheet) = sheets.iter().find(|t| t.version == version) {
        draft.tileset_id = sheet.id.clone();
    }
}

/// The warning for a tileset that was built for another version than the
/// draft's. `None` if they agree or the tileset is unknown.
pub fn version_mismatch(draft: &Profile, sheets: &[TilesetManifest]) -> Option<String> {
    let sheet = sheets.iter().find(|t| t.id == draft.tileset_id)?;
    if sheet.version == draft.version {
        return None;
    }
    let name = |v| match v {
        NetHackVersion::V36 => "NetHack 3.6",
        NetHackVersion::V50 => "NetHack 5.0",
    };
    Some(format!(
        "This tileset was built for {}, but the server runs {}. Tile numbering \
         differs between releases, so the map will show the wrong pictures.",
        name(sheet.version),
        version_tag(draft.version),
    ))
}

/// A deadline on the app clock, in seconds. Rune has no timer object: the
/// app asks for a wake and checks its deadlines when `poll` runs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Timer(Option<f64>);

impl Timer {
    /// Sets the deadline to `now + delay`. A second call moves it, which is
    /// what a debounce wants.
    pub fn arm(&mut self, now: f64, delay: f64) {
        self.0 = Some(now + delay);
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    /// The deadline, for the wake that must come at it.
    pub fn deadline(&self) -> Option<f64> {
        self.0
    }

    pub fn is_armed(&self) -> bool {
        self.0.is_some()
    }

    /// True once, at the first check on or after the deadline.
    pub fn fire(&mut self, now: f64) -> bool {
        match self.0 {
            Some(due) if now >= due => {
                self.0 = None;
                true
            }
            _ => false,
        }
    }
}

/// How long the window size must hold still before the game hears of it.
/// Each resize is a SIGWINCH, and a burst of them can make the server drop
/// the session.
pub const RESIZE_SETTLE_S: f64 = 0.2;

/// How long the screen must hold still before the state log is written. The
/// files are for a reader that looks now and then, not for each frame.
pub const STATE_LOG_DEBOUNCE_S: f64 = 0.15;

/// A value that waits until no newer value comes for a time.
#[derive(Debug, Clone, PartialEq)]
pub struct Debounce<T> {
    timer: Timer,
    pending: Option<T>,
}

impl<T> Default for Debounce<T> {
    fn default() -> Self {
        Debounce { timer: Timer::default(), pending: None }
    }
}

impl<T> Debounce<T> {
    /// Replaces the pending value and starts the wait again.
    pub fn push(&mut self, now: f64, delay: f64, value: T) {
        self.pending = Some(value);
        self.timer.arm(now, delay);
    }

    /// The pending value, once the wait is over.
    pub fn take_due(&mut self, now: f64) -> Option<T> {
        if self.timer.fire(now) { self.pending.take() } else { None }
    }

    /// The pending value now, for the end of a session.
    pub fn deadline(&self) -> Option<f64> {
        self.timer.deadline()
    }

    pub fn flush(&mut self) -> Option<T> {
        self.timer.cancel();
        self.pending.take()
    }
}

/// The size the game is told, once the layout settles.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResizeSettle {
    debounce: Debounce<TermSize>,
    sent: Option<TermSize>,
}

impl ResizeSettle {
    /// The session starts at `size`, so the same size is no news later.
    pub fn started_at(size: TermSize) -> Self {
        ResizeSettle { debounce: Debounce::default(), sent: Some(size) }
    }

    pub fn push(&mut self, now: f64, size: TermSize) {
        self.debounce.push(now, RESIZE_SETTLE_S, size);
    }

    /// The size to send now, if the layout settled on a new one.
    pub fn deadline(&self) -> Option<f64> {
        self.debounce.deadline()
    }

    pub fn due(&mut self, now: f64) -> Option<TermSize> {
        let size = self.debounce.take_due(now)?;
        if same_size(self.sent, size) {
            return None;
        }
        self.sent = Some(size);
        Some(size)
    }
}

/// The smallest font that is still legible, in points.
const MIN_FONT: f32 = 6.0;

/// The fewest rows the game is given: 1 message row, 21 map rows and 3
/// status rows.
///
/// With `statuslines:3` the tty port puts the status window at `rows - 3`
/// and clips nothing (`create_nhwindow` in `win/tty/wintty.c`). On 24 rows
/// that is row 21, the map's last row, so the bottom of the map draws over
/// the first status line, and the map's redraws erase the status and the
/// health bar. NetHack reads the size when it starts and some servers' builds
/// never move the status window later, so the size must be right from the
/// first byte.
pub const MIN_ROWS: u32 = 25;

/// The cell for the largest font, up to `wanted`, at which an 80 x
/// [`MIN_ROWS`] screen fits a `w` x `h` area. `cell` measures the cell at a
/// font size.
///
/// NetHack draws an 80-column map. A smaller terminal wraps the map, and the
/// wrapped glyphs then land where no tile is. A smaller font is better than a
/// broken map.
pub fn fitting_cell(wanted: f32, w: f32, h: f32, cell: impl Fn(f32) -> CellMetrics) -> CellMetrics {
    let mut size = wanted.max(MIN_FONT);
    loop {
        let m = cell(size);
        let fits = fit(w, h, m.width, m.height);
        if (fits.cols >= 80 && fits.rows >= MIN_ROWS) || size <= MIN_FONT {
            return m;
        }
        size = (size - 1.0).max(MIN_FONT);
    }
}

/// The terminal font size in points. The web app had the same floor: under
/// 6 points nothing is legible.
pub fn font_px(p: &Profile) -> f32 {
    (p.font_size as f32 * p.scale).round().max(MIN_FONT)
}

/// The terminal grid in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    pub font_size: f32,
    pub width: f32,
    pub height: f32,
    /// The letter spacing that makes the font's advance equal the cell
    /// width, so text falls on the grid that the tiles use.
    pub tracking: f32,
}

impl CellMetrics {
    /// `advance` is the font's own advance at `font_size`. The cell edges
    /// fall on whole device pixels at `scale`, so a tile edge is never
    /// smeared across two pixels.
    pub fn new(font_size: f32, advance: f32, line_height: f32, letter_spacing: f32, scale: f32) -> Self {
        let device = |v: f32| ((v * scale).round() / scale).max(1.0 / scale);
        let width = device(advance + letter_spacing.max(0.0));
        let height = device(font_size * line_height.max(1.0));
        CellMetrics { font_size, width, height, tracking: width - advance }
    }
}

/// The font stacks the Display panel offers. Profiles hold CSS stacks, so
/// these are CSS stacks too.
pub const FONT_STACKS: [&str; 7] = [
    "PT Mono, monospace",
    "Menlo, DejaVu Sans Mono, Consolas, monospace",
    "SF Mono, Menlo, monospace",
    "Monaco, monospace",
    "Courier New, monospace",
    "Consolas, monospace",
    "monospace",
];

/// The choices for the font select. A stack typed in the profile form is
/// not in the list, and the select must still show it.
pub fn font_choices(current: &str) -> Vec<String> {
    let mut out: Vec<String> = FONT_STACKS.iter().map(|s| s.to_string()).collect();
    if !FONT_STACKS.contains(&current) {
        out.insert(0, current.to_string());
    }
    out
}

/// The first family of a stack, without quotes: the label in the select.
pub fn font_label(stack: &str) -> String {
    stack.split(',').next().unwrap_or("").trim().trim_matches(['"', '\'']).to_string()
}

/// A slider value as the panel shows it.
pub fn fmt2(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    format!("{r}")
}

/// A handful of gaps could be a tile that is truly absent. A map made of
/// them means the wrong sheet.
pub fn sheet_mismatch(report: &PaintReport, sheet: &TilesetManifest) -> Option<SheetMismatch> {
    (report.missing > report.drawn && report.missing > 8).then(|| SheetMismatch {
        asked: report.max_index.max(0) as u32,
        sheet_name: sheet.name.clone(),
        tile_count: sheet.tile_count,
    })
}

/// The result of the local setup check, with what the form needs to drop a
/// stale answer and to wait for typing to stop.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetupCheck {
    /// `None` until a check answers, so "Ready for tiles" is never a guess.
    pub problems: Option<Vec<String>>,
    pub debounce: Timer,
    /// The number of the last check sent. An answer with another number is
    /// for a command the player has since changed.
    pub attempt: u64,
}

impl SetupCheck {
    /// The command changed, or the player came back to the window.
    pub fn request(&mut self, now: f64) {
        self.debounce.arm(now, SETUP_CHECK_DEBOUNCE_S);
    }

    /// Returns the attempt number to start a check with, when the wait is over.
    pub fn start(&mut self, now: f64) -> Option<u64> {
        if !self.debounce.fire(now) {
            return None;
        }
        self.attempt += 1;
        Some(self.attempt)
    }

    /// Records an answer. Returns false and keeps nothing if it is stale.
    pub fn answer(&mut self, attempt: u64, problems: Vec<String>) -> bool {
        if attempt != self.attempt {
            return false;
        }
        self.problems = Some(problems);
        true
    }
}

/// What the banner tells the player, and how loud it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something stops the game from working as it should.
    Problem,
    /// Advice. The game works.
    Hint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub tone: Tone,
    pub title: Option<String>,
    pub text: String,
    /// List items under the text, for the setup problems.
    pub items: Vec<String>,
}

/// The server version as the banner reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerVersionSeen {
    pub text: String,
    pub version: Option<NetHackVersion>,
    pub warning: Option<String>,
}

/// The sheet the game draws with, for the mismatch banner.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetMismatch {
    /// The highest tile number the server asked for.
    pub asked: u32,
    pub sheet_name: String,
    pub tile_count: u32,
}

/// Everything the play screen knows about the game in progress, apart from
/// the terminal itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Play {
    pub profile: Profile,
    pub tiles_enabled: bool,
    pub show_display: bool,
    /// Whether the font menu in the display panel is open.
    pub font_open: bool,
    /// Set when the grace period ends with no tile codes.
    pub tiledata_hint: bool,
    pub grace: Timer,
    /// What is known to stop a local game from showing tiles.
    pub setup_problems: Vec<String>,
    pub server_version: Option<ServerVersionSeen>,
    /// Set by the terminal view (D2) when the sheet is too small for the
    /// tile numbers the server sends.
    pub sheet_mismatch: Option<SheetMismatch>,
    /// A display change that waits out its debounce before it is saved.
    pub display_save: Timer,
    pub unsaved_display: bool,
    /// Pasted text that waits for the player to confirm it. A paste goes to
    /// the game as keys, so a stray one could do anything a player can.
    pub paste: Option<String>,
}

impl Play {
    /// The play state at connect time. The grace timer starts at once.
    pub fn new(profile: Profile, now: f64) -> Self {
        let mut grace = Timer::default();
        grace.arm(now, TILEDATA_GRACE_S);
        Play {
            profile,
            tiles_enabled: true,
            show_display: false,
            font_open: false,
            tiledata_hint: false,
            grace,
            setup_problems: Vec::new(),
            server_version: None,
            sheet_mismatch: None,
            display_save: Timer::default(),
            unsaved_display: false,
            paste: None,
        }
    }

    /// The first tile code arrived: the setup works.
    pub fn tiledata_seen(&mut self) {
        self.tiledata_hint = false;
        self.setup_problems.clear();
        self.grace.cancel();
    }

    /// Checks the timers. Returns true if something changed.
    pub fn tick(&mut self, now: f64) -> bool {
        if self.grace.fire(now) {
            self.tiledata_hint = true;
            return true;
        }
        false
    }

    /// The banners under the play bar, in the order they show.
    pub fn banners(&self) -> Vec<Banner> {
        let mut out = Vec::new();
        if !self.setup_problems.is_empty() {
            out.push(Banner {
                tone: Tone::Problem,
                title: None,
                text: "This game will not show tiles:".into(),
                items: self.setup_problems.clone(),
            });
        } else if self.tiledata_hint {
            out.push(Banner {
                tone: Tone::Hint,
                title: Some("No tiles yet.".into()),
                text: tiledata_hint(self.profile.transport).into(),
                items: Vec::new(),
            });
        }
        if let Some(warning) = self.server_version.as_ref().and_then(|v| v.warning.clone()) {
            out.push(Banner { tone: Tone::Problem, title: None, text: warning, items: Vec::new() });
        }
        if let Some(m) = &self.sheet_mismatch {
            let other = match self.profile.version {
                NetHackVersion::V36 => "5.0 / 3.7",
                NetHackVersion::V50 => "3.6.x",
            };
            out.push(Banner {
                tone: Tone::Problem,
                title: Some("These tiles do not match the server.".into()),
                text: format!(
                    "It asked for tile {}, but {} only has {}. Disconnect and set \
                     this profile's NetHack version to {other}.",
                    m.asked, m.sheet_name, m.tile_count
                ),
                items: Vec::new(),
            });
        }
        out
    }
}

/// What to fix when no tile codes come. Only the tty port sends them, and
/// a local build can lack them at compile time.
fn tiledata_hint(transport: Transport) -> &'static str {
    match transport {
        Transport::Local => {
            "Your ~/.nethackrc needs OPTIONS=vt_tiledata and OPTIONS=windowtype:tty. \
             If that changes nothing, this NetHack was built without TTY_TILES_ESCCODES. \
             Most packaged builds leave it out. The game plays fine, in ASCII."
        }
        Transport::Ssh => {
            "Your .nethackrc on the server needs OPTIONS=vt_tiledata and \
             OPTIONS=windowtype:tty. Only the tty interface sends tile data, so \
             windowtype:curses never does. Fix it, then start a new game."
        }
    }
}

/// The text fields of the profile form, before they are checked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormText {
    pub name: String,
    pub command: String,
    pub host: String,
    pub port: String,
    pub ssh_user: String,
    pub game_user: String,
    pub font_family: String,
    pub font_size: String,
    pub scale: String,
}

impl FormText {
    pub fn from_profile(p: &Profile) -> Self {
        FormText {
            name: p.name.clone(),
            command: p.command.clone(),
            host: p.host.clone(),
            port: p.port.to_string(),
            ssh_user: p.ssh_user.clone(),
            game_user: p.game_user.clone(),
            font_family: p.font_family.clone(),
            font_size: p.font_size.to_string(),
            scale: p.scale.to_string(),
        }
    }

    /// Puts the text into `base`. On failure, returns the names of the
    /// fields that are wrong, so the form can mark each one.
    pub fn apply(&self, base: &Profile) -> Result<Profile, Vec<&'static str>> {
        let mut p = base.clone();
        let mut bad = Vec::new();
        let ssh = p.transport == Transport::Ssh;

        p.name = self.name.trim().to_string();
        if p.name.is_empty() {
            bad.push("name");
        }
        p.command = self.command.trim().to_string();
        p.game_user = self.game_user.trim().to_string();
        p.host = self.host.trim().to_string();
        p.ssh_user = self.ssh_user.trim().to_string();
        if ssh && p.host.is_empty() {
            bad.push("host");
        }
        if ssh && p.ssh_user.is_empty() {
            bad.push("ssh_user");
        }
        match self.port.trim().parse::<u16>() {
            Ok(port) if port >= 1 => p.port = port,
            _ if ssh => bad.push("port"),
            _ => {}
        }
        p.font_family = self.font_family.trim().to_string();
        if p.font_family.is_empty() {
            p.font_family = DEFAULT_FONT.into();
        }
        match self.font_size.trim().parse::<u32>() {
            Ok(size) if (6..=72).contains(&size) => p.font_size = size,
            _ => bad.push("font_size"),
        }
        match self.scale.trim().parse::<f32>() {
            Ok(scale) if (0.5..=4.0).contains(&scale) => p.scale = scale,
            _ => bad.push("scale"),
        }

        if bad.is_empty() {
            Ok(p)
        } else {
            Err(bad)
        }
    }
}

/// The password to save. An empty field means "leave it as it is", so a
/// player who edits only the name does not lose the saved password.
pub fn password_to_save(field: &str) -> Option<String> {
    (!field.is_empty()).then(|| field.to_string())
}

/// The profile to select when the list loads: the one already selected if
/// it still exists, else the last one played, else the first.
pub fn pick_selected(
    current: Option<&str>,
    last_used: Option<&str>,
    profiles: &[Profile],
) -> Option<String> {
    let exists = |id: &&str| profiles.iter().any(|p| p.id == *id);
    current
        .filter(exists)
        .or(last_used.filter(exists))
        .map(str::to_string)
        .or_else(|| profiles.first().map(|p| p.id.clone()))
}

/// The pasted text as the confirm dialog shows it: each character that
/// draws nothing gets a visible mark, so nothing goes to the game unseen.
/// A line break shows a mark and still breaks the line.
pub fn paste_preview(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            ' ' => out.push('·'),
            '\t' => out.push('→'),
            '\n' => out.push_str("↵\n"),
            '\u{7f}' => out.push('␡'),
            // The Control Pictures block holds a symbol for each C0 code.
            '\0'..='\u{1f}' => out.push(char::from_u32(0x2400 + ch as u32).unwrap_or('?')),
            '\u{a0}' => out.push('⍽'),
            c if c.is_control()
                || c.is_whitespace()
                || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}') =>
            {
                out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// The bytes a paste sends. Every line break goes as CR, as the Return key
/// sends it: NetHack reads LF (^J) as "rush south".
pub fn paste_bytes(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(id: &str, version: NetHackVersion) -> TilesetManifest {
        TilesetManifest {
            id: id.into(),
            name: format!("Sheet {id}"),
            version,
            tile_width: 16,
            tile_height: 16,
            columns: 40,
            tile_count: 1476,
        }
    }

    fn sheets() -> Vec<TilesetManifest> {
        vec![sheet("s36", NetHackVersion::V36), sheet("s50", NetHackVersion::V50)]
    }

    fn ssh(name: &str, host: &str) -> Profile {
        Profile { host: host.into(), ssh_user: "nethack".into(), ..Profile::new("id", name) }
    }

    #[test]
    fn status_line_covers_each_state() {
        assert_eq!(status_line(None), "");
        assert_eq!(status_line(Some(&Status::Connecting("h:22".into()))), "Connecting to h:22");
        assert_eq!(status_line(Some(&Status::Connected("h".into()))), "Connected to h");
        assert_eq!(status_line(Some(&Status::Info("Logged in".into()))), "Logged in");
        assert_eq!(status_line(Some(&Status::Error("refused".into()))), "refused");
        assert_eq!(status_line(Some(&Status::Closed(None))), "Disconnected");
        assert_eq!(
            status_line(Some(&Status::Closed(Some("EOF".into())))),
            "Disconnected: EOF"
        );
    }

    #[test]
    fn new_profile_has_the_old_defaults() {
        let p = new_profile("s36", 36 * 36 + 1);
        assert_eq!(p.id, "profile-101");
        assert_eq!(p.name, "");
        assert_eq!(p.transport, Transport::Ssh);
        assert_eq!(p.port, 22);
        assert_eq!(p.ssh_user, "nethack");
        assert_eq!(p.version, NetHackVersion::V36);
        assert_eq!(p.tileset_id, "s36");
        assert_eq!(p.font_family, DEFAULT_FONT);
        assert_eq!(p.font_size, 16);
        assert_eq!((p.scale, p.line_height, p.letter_spacing), (1.0, 1.0, 0.0));
        assert!(!p.pixel_perfect && !p.state_log_enabled);
        assert_eq!(p.state_log_directory, "");
        assert_eq!(new_profile("", 0).id, "profile-0");
    }

    #[test]
    fn server_row_text() {
        let mut p = ssh("Hardfought (US)", "us.hardfought.org");
        assert_eq!(server_name(&p), "Hardfought (US)");
        assert_eq!(server_where(&p), "nethack@us.hardfought.org");
        p.port = 2222;
        assert_eq!(server_where(&p), "nethack@us.hardfought.org:2222");
        p.name.clear();
        assert_eq!(server_name(&p), "us.hardfought.org");

        let mut local = Profile { transport: Transport::Local, ..Profile::new("l", "") };
        assert_eq!(server_name(&local), "This computer");
        assert_eq!(server_where(&local), "NetHack on this computer");
        local.command = "/usr/games/nethack".into();
        assert_eq!(server_where(&local), "/usr/games/nethack");

        assert_eq!(version_tag(NetHackVersion::V36), "3.6");
        assert_eq!(version_tag(NetHackVersion::V50), "5.0");
    }

    #[test]
    fn set_version_follows_with_the_tileset() {
        let mut p = ssh("a", "h");
        p.tileset_id = "s36".into();
        set_version(&mut p, NetHackVersion::V50, &sheets());
        assert_eq!((p.version, p.tileset_id.as_str()), (NetHackVersion::V50, "s50"));

        // No sheet for the version: the version changes, the sheet stays.
        let only36 = vec![sheet("s36", NetHackVersion::V36)];
        p.tileset_id = "custom".into();
        set_version(&mut p, NetHackVersion::V36, &only36);
        assert_eq!(p.tileset_id, "s36");
        set_version(&mut p, NetHackVersion::V50, &only36);
        assert_eq!((p.version, p.tileset_id.as_str()), (NetHackVersion::V50, "s36"));
    }

    #[test]
    fn version_mismatch_text() {
        let mut p = ssh("a", "h");
        p.tileset_id = "s36".into();
        assert_eq!(version_mismatch(&p, &sheets()), None);
        p.version = NetHackVersion::V50;
        let text = version_mismatch(&p, &sheets()).unwrap();
        assert!(text.starts_with("This tileset was built for NetHack 3.6, but the server runs 5.0."));
        p.tileset_id = "unknown".into();
        assert_eq!(version_mismatch(&p, &sheets()), None);
    }

    #[test]
    fn banners_come_in_priority_order() {
        let mut play = Play::new(ssh("a", "h"), 0.0);
        assert!(play.banners().is_empty());

        play.tiledata_hint = true;
        assert_eq!(play.banners()[0].tone, Tone::Hint);
        assert!(play.banners()[0].text.contains("windowtype:curses"));

        // Known problems replace the general hint.
        play.setup_problems = vec!["no vt_tiledata".into()];
        play.server_version = Some(ServerVersionSeen {
            text: "5.0.0".into(),
            version: Some(NetHackVersion::V50),
            warning: Some("The server runs 5.0.0.".into()),
        });
        play.sheet_mismatch =
            Some(SheetMismatch { asked: 1500, sheet_name: "Vanilla".into(), tile_count: 1476 });
        let b = play.banners();
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].items, vec!["no vt_tiledata".to_string()]);
        assert_eq!(b[1].text, "The server runs 5.0.0.");
        assert!(b[2].text.contains("asked for tile 1500, but Vanilla only has 1476"));
        assert!(b[2].text.ends_with("version to 5.0 / 3.7."));
    }

    #[test]
    fn local_hint_names_the_compile_option() {
        let local = Profile { transport: Transport::Local, ..Profile::new("l", "") };
        let mut play = Play::new(local, 0.0);
        play.tiledata_hint = true;
        assert!(play.banners()[0].text.contains("TTY_TILES_ESCCODES"));
    }

    #[test]
    fn grace_timer_shows_the_hint_once_and_tile_codes_cancel_it() {
        let mut play = Play::new(ssh("a", "h"), 10.0);
        assert!(!play.tick(49.9));
        assert!(play.tick(50.0));
        assert!(play.tiledata_hint);
        assert!(!play.tick(60.0));

        let mut play = Play::new(ssh("a", "h"), 0.0);
        play.setup_problems = vec!["x".into()];
        play.tiledata_seen();
        assert!(!play.tick(100.0));
        assert!(!play.tiledata_hint && play.setup_problems.is_empty());
    }

    #[test]
    fn setup_check_waits_for_typing_and_drops_stale_answers() {
        let mut c = SetupCheck::default();
        assert_eq!(c.problems, None);
        c.request(0.0);
        c.request(0.3); // more typing moves the deadline
        assert_eq!(c.start(0.5), None);
        let first = c.start(0.7).unwrap();
        assert_eq!(c.start(0.8), None);

        c.request(1.0);
        let second = c.start(1.4).unwrap();
        assert!(!c.answer(first, vec!["old".into()]));
        assert_eq!(c.problems, None);
        assert!(c.answer(second, Vec::new()));
        assert_eq!(c.problems, Some(Vec::new()));
    }

    #[test]
    fn form_text_checks_each_field() {
        let base = new_profile("s36", 0);
        let mut text = FormText::from_profile(&base);
        assert_eq!(text.apply(&base), Err(vec!["name", "host"]));

        text.name = " NAO ".into();
        text.host = "nethack.alt.org".into();
        text.port = "0".into();
        text.font_size = "5".into();
        text.scale = "4.5".into();
        assert_eq!(text.apply(&base), Err(vec!["port", "font_size", "scale"]));

        text.port = "2222".into();
        text.font_size = "18".into();
        text.scale = "1.25".into();
        let p = text.apply(&base).unwrap();
        assert_eq!((p.name.as_str(), p.port, p.font_size, p.scale), ("NAO", 2222, 18, 1.25));

        // A local profile has no host or port to check.
        let local = Profile { transport: Transport::Local, ..base.clone() };
        let mut text = FormText::from_profile(&local);
        text.name = "Here".into();
        text.port = String::new();
        text.ssh_user = String::new();
        assert!(text.apply(&local).is_ok());
    }

    #[test]
    fn empty_password_leaves_the_saved_one() {
        assert_eq!(password_to_save(""), None);
        assert_eq!(password_to_save("hunter2"), Some("hunter2".into()));
    }

    #[test]
    fn selection_prefers_current_then_last_used_then_first() {
        let a = Profile::new("a", "A");
        let b = Profile::new("b", "B");
        let list = vec![a, b];
        assert_eq!(pick_selected(Some("b"), Some("a"), &list).as_deref(), Some("b"));
        assert_eq!(pick_selected(Some("gone"), Some("b"), &list).as_deref(), Some("b"));
        assert_eq!(pick_selected(None, Some("gone"), &list).as_deref(), Some("a"));
        assert_eq!(pick_selected(None, None, &[]), None);
    }

    #[test]
    fn timer_fires_once() {
        let mut t = Timer::default();
        assert!(!t.fire(1.0));
        t.arm(1.0, 0.5);
        assert!(t.is_armed());
        assert!(!t.fire(1.4));
        assert!(t.fire(1.5));
        assert!(!t.fire(2.0));
    }

    #[test]
    fn debounce_keeps_the_last_value_and_waits_for_quiet() {
        let mut d = Debounce::default();
        d.push(0.0, 0.2, 1);
        d.push(0.1, 0.2, 2);
        assert_eq!(d.take_due(0.25), None);
        assert_eq!(d.take_due(0.31), Some(2));
        assert_eq!(d.take_due(1.0), None);
    }

    #[test]
    fn debounce_flush_gives_the_pending_value_at_once() {
        let mut d = Debounce::default();
        assert_eq!(d.flush(), None);
        d.push(0.0, 10.0, "files");
        assert_eq!(d.flush(), Some("files"));
        assert_eq!(d.take_due(20.0), None);
    }

    #[test]
    fn resize_goes_out_once_the_layout_settles_and_only_when_new() {
        let size = |cols, rows| TermSize { cols, rows };
        let mut r = ResizeSettle::default();
        r.push(0.0, size(90, 30));
        r.push(0.1, size(100, 30));
        assert_eq!(r.due(0.2), None);
        assert_eq!(r.due(0.31), Some(size(100, 30)));
        // The same size again is no news to the game: no SIGWINCH.
        r.push(1.0, size(100, 30));
        assert_eq!(r.due(2.0), None);
        r.push(3.0, size(80, 24));
        assert_eq!(r.due(3.21), Some(size(80, 24)));
    }

    /// A cell that grows with the font, as a monospace font does.
    fn cell_at(px: f32) -> CellMetrics {
        CellMetrics::new(px, px * 0.6, 1.2, 0.0, 2.0)
    }

    #[test]
    fn a_font_too_big_for_the_window_shrinks_until_80_columns_fit() {
        // At 32 points only 41 columns fit 800 points, and NetHack wraps
        // its 80-column map. At 17 points the cell rounds to 10, so 80 fit.
        let m = fitting_cell(32.0, 800.0, 700.0, cell_at);
        assert_eq!(m.font_size, 17.0);
        assert!(fit(800.0, 700.0, m.width, m.height).cols >= 80);
    }

    #[test]
    fn a_window_too_short_for_25_rows_shrinks_the_font_too() {
        // At 10 points the cell is 12 high and only 24 rows fit 290, which
        // puts a third status line on the map's last row.
        let m = fitting_cell(16.0, 2000.0, 290.0, cell_at);
        assert!(fit(2000.0, 290.0, m.width, m.height).rows >= MIN_ROWS);
    }


    #[test]
    fn a_font_that_fits_is_left_alone() {
        assert_eq!(fitting_cell(12.0, 2000.0, 1000.0, cell_at).font_size, 12.0);
    }

    #[test]
    fn the_font_never_shrinks_below_legible() {
        assert_eq!(fitting_cell(16.0, 100.0, 100.0, cell_at).font_size, 6.0);
    }

    #[test]
    fn font_px_has_a_floor() {
        let mut p = Profile::new("a", "A");
        p.font_size = 16;
        p.scale = 1.5;
        assert_eq!(font_px(&p), 24.0);
        p.font_size = 2;
        assert_eq!(font_px(&p), 6.0);
    }

    #[test]
    fn cells_land_on_device_pixels() {
        // 9.6 points of advance and 0.5 of spacing at 2x: 20.2 device
        // pixels, so 20, which is 10 points.
        let m = CellMetrics::new(16.0, 9.6, 1.0, 0.5, 2.0);
        assert_eq!(m.width, 10.0);
        assert_eq!(m.height, 16.0);
        assert!((m.tracking - 0.4).abs() < 1e-5);
        // A line height under 1 and negative spacing are clamped.
        let m = CellMetrics::new(16.0, 9.6, 0.5, -3.0, 1.0);
        assert_eq!(m.width, 10.0);
        assert_eq!(m.height, 16.0);
    }

    #[test]
    fn font_choices_keep_the_profiles_own_font_first() {
        let list = font_choices("Iosevka, monospace");
        assert_eq!(list[0], "Iosevka, monospace");
        assert_eq!(list.len(), FONT_STACKS.len() + 1);
        assert_eq!(font_choices("Monaco, monospace").len(), FONT_STACKS.len());
        assert_eq!(font_label("\"SF Mono\", Menlo"), "SF Mono");
        assert_eq!(font_label("monospace"), "monospace");
    }

    #[test]
    fn slider_values_show_two_decimals_at_most() {
        assert_eq!(fmt2(1.0), "1");
        assert_eq!(fmt2(1.25), "1.25");
        assert_eq!(fmt2(1.1500001), "1.15");
    }

    #[test]
    fn a_map_of_missing_tiles_means_the_wrong_sheet() {
        let m = sheet("s36", NetHackVersion::V36);
        let report = |drawn, missing| PaintReport { drawn, missing, max_index: 1500 };
        assert_eq!(sheet_mismatch(&report(0, 8), &m), None);
        assert_eq!(sheet_mismatch(&report(10, 10), &m), None);
        assert_eq!(
            sheet_mismatch(&report(3, 9), &m),
            Some(SheetMismatch { asked: 1500, sheet_name: "Sheet s36".into(), tile_count: 1476 })
        );
    }

    #[test]
    fn the_paste_preview_shows_every_invisible() {
        assert_eq!(paste_preview("a b\tc"), "a·b→c");
        // Each line break shows a mark and still breaks the line, so a
        // long paste stays readable.
        assert_eq!(paste_preview("one\ntwo\r\nthree\r"), "one↵\ntwo␍↵\nthree␍");
        assert_eq!(paste_preview("\x1b[A\x7f\x00"), "␛[A␡␀");
        assert_eq!(paste_preview("nb\u{a0}sp\u{200b}zw\u{feff}"), "nb⍽sp⟨U+200B⟩zw⟨U+FEFF⟩");
    }

    #[test]
    fn a_paste_sends_each_line_break_as_return() {
        // NetHack reads LF (^J) as "rush south", so a pasted line must end
        // in CR, as the Return key sends.
        assert_eq!(paste_bytes("Elbereth\n"), b"Elbereth\r");
        assert_eq!(paste_bytes("a\r\nb\rc\nd"), b"a\rb\rc\rd");
        assert_eq!(paste_bytes("x\ty é"), "x\ty é".as_bytes());
    }
}
