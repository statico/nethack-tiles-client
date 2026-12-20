//! The window: state, screens, and the link to the controller.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::{App, AppHandle, AppSpec, Chrome, Cursor, Cx, El, Ime, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Checkbox, Dialog, Kit, Select, SelectAppearance, Slider};

use crate::controller::{Controller, Status, UiEvent, bundled_tilesets};
use crate::demux::StreamItem;
use crate::glyph::{GlyphFlags, NetHackVersion};
use crate::profiles::{Profile, Transport};
use crate::term::size::TermSize;
use crate::tileset::{Tileset, TilesetManifest};
use crate::update::{self, Release};
use crate::ui::model::{
    Banner, DISPLAY_SAVE_DEBOUNCE_S, Play, ServerVersionSeen, TILEDATA_GRACE_S, Tone, fmt2, font_choices,
    font_label, new_profile, password_to_save, paste_bytes, paste_preview, pick_selected, server_name, server_where, status_line, tiles,
    version_tag,
};
use crate::ui::terminal_view::{self, TermView, measure_cell};
use crate::ui::profile_form::{self, Form};
use crate::ui::theme::{
    self, BLOOD, BLOOD_INK, CELL, DEEP, EDGE, GOLD, PANEL, PANEL_LIFT, PARCHMENT, PARCHMENT_DIM, STONE, TILE_SCALE, c,
};
use crate::ui::tile_icon::{Sheet, tile_icon};

const AUTHOR_URL: &str = "https://github.com/statico";
const REPO_URL: &str = "https://github.com/statico/nethack-tiles-client";
const SPOILERS_URL: &str = "https://nethack.statico.io";
/// The sheet the window's own tiles come from. The indices in
/// [`tiles`] are 3.6.7 numbers, whatever sheet the game uses.
const CHROME_SHEET: &str = "vanilla-3.6.7-16";
/// The terminal size the session starts with, until the terminal view (D2)
/// measures the window.
const START_COLS: u32 = 80;
const START_ROWS: u32 = super::model::MIN_ROWS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    List,
    Edit,
}

pub struct State {
    /// For work on other threads to come back. `None` in unit tests.
    handle: Option<AppHandle<State>>,
    /// Made after the window opens, on another thread: it reads the disk and,
    /// on the first run, probes for a local NetHack. Headless snapshots never
    /// make one, so they touch no files.
    pub controller: Option<Arc<Controller>>,
    /// True once the profiles are read, so "Nothing here yet" never shows
    /// while they load.
    pub loaded: bool,
    /// The bundled sheets by id, uploaded for drawing. The game's sheet is
    /// `sheets[&play.profile.tileset_id]`.
    pub sheets: HashMap<String, Sheet>,
    /// Sorted by name, for the tileset picker.
    pub manifests: Vec<TilesetManifest>,
    pub profiles: Vec<Profile>,
    pub selected: Option<String>,
    pub screen: Screen,
    pub form: Form,
    pub status: Option<Status>,
    pub play: Option<Play>,
    /// The terminal of the game in progress. It lives beside `play`, not in
    /// it, because it holds a thread and an image, which `Play` must not.
    pub term: Option<TermView>,
    pub error: Option<String>,
    /// A newer release than this one, until the player dismisses it.
    pub update: Option<Release>,
}

impl State {
    pub fn new(handle: Option<AppHandle<State>>) -> Self {
        let (sheets, manifests, error) = match bundled_tilesets() {
            Ok(sets) => {
                let mut manifests: Vec<_> = sets.values().map(|t: &Tileset| t.manifest().clone()).collect();
                manifests.sort_by(|a, b| a.name.cmp(&b.name));
                (sets.iter().map(|(id, t)| (id.clone(), Sheet::new(t))).collect(), manifests, None)
            }
            Err(e) => (HashMap::new(), Vec::new(), Some(e)),
        };
        State {
            handle,
            controller: None,
            loaded: false,
            sheets,
            manifests,
            profiles: Vec::new(),
            selected: None,
            screen: Screen::List,
            form: Form::new(Profile::new("", ""), true),
            status: None,
            play: None,
            term: None,
            error,
            update: None,
        }
    }

    fn chrome(&self) -> Option<&Sheet> {
        self.sheets.get(CHROME_SHEET)
    }

    fn set_profiles(&mut self, profiles: Vec<Profile>, last_used: Option<String>) {
        self.selected = pick_selected(self.selected.as_deref(), last_used.as_deref(), &profiles);
        self.profiles = profiles;
        self.loaded = true;
    }
}

/// Runs `work` on its own thread and gives the result to `done` on the UI
/// thread. For anything that can block: the keychain, the disk, a NetHack
/// binary. Does nothing without a handle, as in a unit test.
pub fn background<T: Send + 'static>(
    s: &State,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut State, T, &mut Tx) + Send + 'static,
) {
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let out = work();
        handle.update(move |s, tx| done(s, out, tx));
    });
}

/// Runs a controller call in the background, then `done`. An error goes to
/// the banner.
fn with_controller<T: Send + 'static>(
    s: &State,
    work: impl FnOnce(&Controller) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut State, T, &mut Tx) + Send + 'static,
) {
    let Some(ctl) = s.controller.clone() else { return };
    background(s, move || work(&ctl), move |s, out, tx| match out {
        Ok(v) => done(s, v, tx),
        Err(e) => s.error = Some(e),
    });
}

// ---- Events ------------------------------------------------------------

fn on_event(s: &mut State, event: UiEvent, tx: &mut Tx) {
    match event {
        UiEvent::Stream(items) => {
            feed_stream(s, items, tx.clock());
            // The tile layer paints in `poll`, once per frame however many
            // batches came.
            tx.request_poll();
        }
        UiEvent::Status(status) => {
            if let Status::Error(e) = &status {
                s.error = Some(e.clone());
            }
            if matches!(status, Status::Closed(_)) {
                end_session(s);
            }
            s.status = Some(status);
        }
        UiEvent::TiledataSeen => {
            if let Some(play) = &mut s.play {
                play.tiledata_seen();
            }
        }
        UiEvent::ServerVersion { text, version, warning } => {
            if let Some(play) = &mut s.play {
                play.server_version = Some(ServerVersionSeen { text, version, warning });
            }
        }
    }
}

/// Plays a batch from the server into the terminal, and sends back what
/// the terminal answers.
fn feed_stream(s: &mut State, items: Vec<(StreamItem, Option<GlyphFlags>)>, now: f64) {
    let (Some(play), Some(term)) = (&s.play, &mut s.term) else { return };
    // The banner names the version the server runs, which can differ from
    // what the profile says. The flags mean what that version means.
    let version = play.server_version.as_ref().and_then(|v| v.version).unwrap_or(play.profile.version);
    let items: Vec<StreamItem> = items.into_iter().map(|(item, _)| item).collect();
    let replies = term.feed(&items, version, now);
    if let (false, Some(ctl)) = (replies.is_empty(), &s.controller) {
        let _ = ctl.write(replies);
    }
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.screen == Screen::Edit {
        profile_form::poll_check(s, now);
    }
    if let Some(play) = &mut s.play {
        changed |= play.tick(now);
        if play.display_save.fire(now) {
            flush_display(s);
        }
    }
    changed |= poll_term(s, now, tx);
    changed
}

/// The terminal's timed work: paint, resize and state log.
fn poll_term(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let (Some(play), Some(term)) = (&mut s.play, &mut s.term) else { return false };
    let mut changed = false;
    if play.tiles_enabled {
        let id = play.profile.tileset_id.as_str();
        let sheet = s.sheets.get(id).map(|sheet| (id, sheet));
        if let Some(m) = term.paint(sheet, play.profile.pixel_perfect) {
            changed |= play.sheet_mismatch.as_ref() != Some(&m);
            play.sheet_mismatch = Some(m);
        }
    }
    if let Some(size) = term.resize.due(now) {
        if let Some(ctl) = &s.controller {
            let _ = ctl.resize(size.cols, size.rows);
        }
    }
    term.write_log(now, false);
    for due in [term.resize.deadline(), term.log_deadline()].into_iter().flatten() {
        tx.wake_after(Duration::from_secs_f64((due - now).max(0.0)));
    }
    changed
}

/// The player came back to the window, maybe from editing `.nethackrc`.
fn on_focus(s: &mut State, focused: bool, tx: &mut Tx) {
    if focused && s.screen == Screen::Edit {
        profile_form::request_check(s, tx);
    }
}

// ---- Actions -----------------------------------------------------------

fn connect(s: &mut State, id: &str, tx: &mut Tx) {
    s.error = None;
    // Selecting also picks the game's tile sheet: the play screen draws
    // with the selected profile's sheet.
    s.selected = Some(id.to_string());
    let Some(profile) = s.profiles.iter().find(|p| p.id == id).cloned() else { return };
    let Some(ctl) = s.controller.clone() else { return };
    if let Err(e) = ctl.connect(id, START_COLS, START_ROWS) {
        s.error = Some(e);
        return;
    }
    tx.wake_after(Duration::from_secs_f64(TILEDATA_GRACE_S));
    // A local setup can be checked at once. To wait out the grace period
    // only to say that something is wrong helps nobody.
    if profile.transport == Transport::Local {
        let command = profile.command.clone();
        background(s, move || crate::local::check_setup(&command), |s, problems, _| {
            if let Some(play) = &mut s.play {
                play.setup_problems = problems;
            }
        });
    }
    let size = TermSize { cols: START_COLS, rows: START_ROWS };
    let metrics = measure_cell(&profile, tx.scale());
    s.term = Some(TermView::new(&profile, metrics, tx.scale(), size));
    s.play = Some(Play::new(profile, tx.clock()));
}

fn disconnect(s: &mut State) {
    if let Some(ctl) = &s.controller {
        let _ = ctl.disconnect();
    }
    end_session(s);
}

/// Keeps what is still waiting to be saved or written, then leaves the
/// play screen.
fn end_session(s: &mut State) {
    // A change made a moment before quitting is still worth keeping.
    flush_display(s);
    if let Some(term) = &mut s.term {
        term.write_log(0.0, true);
    }
    s.term = None;
    s.play = None;
}

/// Writes display changes that are still waiting out their debounce.
fn flush_display(s: &mut State) {
    let Some(play) = &mut s.play else { return };
    if !std::mem::take(&mut play.unsaved_display) {
        return;
    }
    play.display_save.cancel();
    let profile = play.profile.clone();
    // The list keeps its own copy, and the next game starts from it.
    if let Some(p) = s.profiles.iter_mut().find(|p| p.id == profile.id) {
        *p = profile.clone();
    }
    with_controller(s, move |c| c.save_profile(profile, None), |_, _, _| {});
}

/// The player changed a display setting. It shows at once and is saved
/// once the player stops changing it.
fn set_display(s: &mut State, now: f64, tx: &mut Tx, change: impl FnOnce(&mut Profile)) {
    let Some(play) = &mut s.play else { return };
    change(&mut play.profile);
    play.unsaved_display = true;
    play.display_save.arm(now, DISPLAY_SAVE_DEBOUNCE_S);
    tx.wake_after(Duration::from_secs_f64(DISPLAY_SAVE_DEBOUNCE_S));
    if let Some(term) = &mut s.term {
        term.set_display(&play.profile, tx.scale(), now);
    }
}

// ---- Keys --------------------------------------------------------------

/// The key of the terminal element, for focus.
const TERMINAL: &str = "terminal";

/// Keys for the game. Only the terminal sees them, so a key typed into the
/// display panel stays there.
fn terminal_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(term) = &s.term else { return false };
    // The platform's paste chord (Ctrl+V or Shift+Insert off the Mac; Cmd+V
    // sends nothing anyway) goes on to the root's paste handler.
    if ev.edit_command() == Some('v') {
        return false;
    }
    let physical = tx.physical_key().map(|k| format!("{k:?}"));
    let bytes = terminal_view::key_bytes(ev, physical.as_deref(), cfg!(target_os = "macos"), term.emu.app_cursor());
    if bytes.is_empty() {
        // An app chord, such as Cmd+Q on a Mac.
        return false;
    }
    if let Some(ctl) = &s.controller {
        let _ = ctl.write(bytes);
    }
    true
}

/// Ctrl+R redraws the game screen from anywhere on the play screen, as in
/// the web app: after a resize the screen can be out of step.
fn capture_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // The paste dialog has the keys while it is open.
    if s.term.is_none() || s.play.as_ref().is_some_and(|p| p.paste.is_some()) {
        return false;
    }
    let physical = tx.physical_key().map(|k| format!("{k:?}"));
    if !terminal_view::is_redraw(ev, physical.as_deref(), cfg!(target_os = "macos")) {
        return false;
    }
    if let Some(ctl) = &s.controller {
        let _ = ctl.write(vec![0x12]);
    }
    tx.focus(TERMINAL, false);
    true
}

/// What an input method composed, such as an accented letter.
fn on_ime(s: &mut State, ime: &Ime, _tx: &mut Tx) -> bool {
    let (Ime::Commit(text), Some(_)) = (ime, &s.term) else { return false };
    if let Some(ctl) = &s.controller {
        let _ = ctl.write(text.as_bytes().to_vec());
    }
    true
}

fn open_form(s: &mut State, profile: Profile, is_new: bool, tx: &mut Tx) {
    let id = profile.id.clone();
    s.form = Form::new(profile, is_new);
    s.screen = Screen::Edit;
    profile_form::request_check(s, tx);
    if !is_new {
        with_controller(s, {
            let id = id.clone();
            move |c| c.has_saved_password(&id)
        }, move |s, saved, _| {
            if s.form.draft.id == id {
                s.form.password_saved = saved;
            }
        });
    }
}

fn add_server(s: &mut State, tx: &mut Tx) {
    let sheet = s.manifests.iter().find(|m| m.version == NetHackVersion::V36).or(s.manifests.first());
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let profile = new_profile(sheet.map_or("", |m| m.id.as_str()), now_ms);
    open_form(s, profile, true, tx);
}

pub fn save_profile(s: &mut State, _tx: &mut Tx) {
    let profile = match s.form.text().apply(&s.form.draft) {
        Ok(p) => p,
        Err(bad) => {
            s.form.invalid = bad;
            return;
        }
    };
    s.form.invalid.clear();
    let password = password_to_save(&s.form.password.text);
    // The keychain can block, so the save runs off the UI thread.
    with_controller(s, move |c| {
        let id = profile.id.clone();
        c.save_profile(profile, password)?;
        Ok((c.profiles(), id))
    }, |s, (profiles, id), _| {
        s.selected = Some(id);
        s.set_profiles(profiles, None);
        s.screen = Screen::List;
    });
}

pub fn delete_profile(s: &mut State, _tx: &mut Tx) {
    let id = s.form.draft.id.clone();
    with_controller(s, move |c| {
        c.delete_profile(&id)?;
        Ok((c.profiles(), c.last_used()))
    }, |s, (profiles, last), _| {
        s.selected = None;
        s.set_profiles(profiles, last);
        s.screen = Screen::List;
    });
}

// ---- Pieces ------------------------------------------------------------

/// How a button looks. The kit's buttons have sheen and shadows, and this
/// app has neither, so it draws its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// The one main action: gold, with deep text.
    Primary,
    Secondary,
    /// Blood text in a quiet box: it reads as a real control, but its
    /// colour warns before the press.
    Danger,
    /// Text only, for links and small actions in a row.
    Quiet,
}

pub fn button(label: &str, look: Look, key: &str) -> El {
    // (fill, hover fill, ink, border, hover border)
    let (fill, hover, ink, border, hover_border) = match look {
        Look::Primary => (Some(c(GOLD)), c(0xffc96e), c(DEEP), None, None),
        Look::Secondary => (Some(c(PANEL)), c(PANEL_LIFT), c(PARCHMENT), Some(c(EDGE)), Some(c(STONE))),
        // Its hover changes only the border: red text on the lift is too
        // faint to read (4:1).
        Look::Danger => (Some(c(PANEL)), c(PANEL), c(BLOOD_INK), Some(c(EDGE)), Some(c(BLOOD))),
        Look::Quiet => (None, c(PANEL_LIFT), c(PARCHMENT_DIM), None, None),
    };
    // The one main action is the one bold label on the page.
    let font = if look == Look::Primary { theme::strong() } else { theme::body().lh(20.0) };
    let mut b = el()
        .key(key.to_string())
        .role("button")
        .label(label)
        .focusable(true)
        .focus_ring(1.0, 2.0, c(GOLD))
        .cursor(Cursor::Pointer)
        .h(theme::FIELD_H)
        .px(if look == Look::Quiet { CELL } else { 2.0 * CELL })
        .center()
        .radius(theme::RADIUS)
        .hover_fill(hover)
        .child(text(label).font(font).color(ink));
    if let Some(f) = fill {
        b = b.fill(f);
    }
    if let Some(e) = border {
        b = b.border(1.0, e);
    }
    if let Some(h) = hover_border {
        b = b.hover_border(h);
    }
    b
}

/// A message across the page with a coloured rule on its left: blood for a
/// problem, gold for a hint.
fn banner(b: &Banner) -> El {
    let rule = match b.tone {
        Tone::Problem => BLOOD,
        Tone::Hint => GOLD,
    };
    let mut body = col().gap(CELL / 2.0).grow(1.0).min_w(0.0);
    let line = match &b.title {
        Some(t) => format!("{t} {}", b.text),
        None => b.text.clone(),
    };
    body = body.child(text(line).font(theme::hint()).color(c(PARCHMENT)).wrap());
    body = body.children(b.items.iter().map(|i| text(format!("- {i}")).font(theme::hint()).color(c(PARCHMENT)).wrap()));
    row()
        .role("alert")
        .w_full()
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 0.0, 2.0], c(rule))
        .px(2.0 * CELL)
        .py(CELL)
        .child(body)
}

/// A newer release is out. It shows only on the list and the form, never
/// over a game.
fn update_banner(r: &Release) -> El {
    let url = r.url.clone();
    row()
        .key("update")
        .role("status")
        .w_full()
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 0.0, 2.0], c(GOLD))
        .pl(2.0 * CELL)
        .pr(CELL)
        .py(CELL)
        .gap(CELL)
        .items_center()
        .child(
            el().grow(1.0).min_w(0.0).child(
                text(format!("Version {} is out. You have {}.", r.version, env!("CARGO_PKG_VERSION")))
                    .font(theme::body())
                    .color(c(PARCHMENT))
                    .wrap(),
            ),
        )
        .child(button("Download", Look::Secondary, "update-download").on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_url(&url);
        }))
        .child(button("Dismiss", Look::Quiet, "update-dismiss").on_press(|s: &mut State| s.update = None))
}

fn error_banner(e: &str) -> El {
    row()
        .key("error")
        .role("alert")
        .w_full()
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 0.0, 2.0], c(BLOOD))
        .pl(2.0 * CELL)
        .pr(CELL)
        .py(CELL)
        .gap(2.0 * CELL)
        .items_center()
        .child(el().grow(1.0).min_w(0.0).child(text(e.to_string()).font(theme::body()).color(c(PARCHMENT)).wrap()))
        .child(button("Dismiss", Look::Secondary, "dismiss").on_press(|s: &mut State| s.error = None))
}

/// The corridor: real tiles on the tileset's own stone ground, framed like
/// a window onto the map. The strip keeps its own width; it never stretches.
fn corridor(s: &State) -> El {
    let strip = row()
        .padding(CELL)
        .fill(c(STONE))
        .border(1.0, c(EDGE))
        .children(tiles::STRIP.iter().map(|&t| tile_icon(s.chrome(), t, TILE_SCALE)));
    row().w_full().child(strip)
}

/// The strip, then the app's name, on the list. The form has its own title
/// under the strip, so two titles do not compete there.
fn masthead(s: &State) -> El {
    if s.screen == Screen::Edit {
        return corridor(s);
    }
    col()
        .w_full()
        .pb(3.0 * CELL)
        .border_sides([0.0, 0.0, 1.0, 0.0], c(EDGE))
        .child(corridor(s))
        .child(el().h(3.0 * CELL))
        .child(text("NetHack Tiles Client").font(theme::title()).color(c(PARCHMENT)))
        .child(
            text("Play on the public servers, with tiles. Your scores stay on their leaderboards.")
                .font(theme::body())
                .color(c(PARCHMENT_DIM))
                .wrap(),
        )
}

/// One server: a staircase down, the way into its dungeon; the name over
/// where it runs; the version; and Edit in a cell of its own.
///
/// The name and the "where" text have a line each. A long local command
/// path can then never take the name's room: the path is cut in the middle,
/// which keeps both the root and the binary's name in view.
fn server_row(s: &State, p: &Profile) -> El {
    let on = s.selected.as_deref() == Some(p.id.as_str());
    let id = p.id.clone();
    let main = row()
        .key(format!("server-{}", p.id))
        .role("button")
        .label(format!("Connect to {}", server_name(p)))
        .focusable(true)
        .focus_ring(1.0, -1.0, c(GOLD))
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_w(0.0)
        .h(7.0 * CELL)
        .pl(2.0 * CELL - 2.0)
        .pr(2.0 * CELL)
        .gap(2.0 * CELL)
        .items_center()
        .border_sides([0.0, 0.0, 0.0, 2.0], c(if on { GOLD } else { PANEL }))
        .fill(c(if on { PANEL_LIFT } else { PANEL }))
        .hover_fill(c(PANEL_LIFT))
        // Every row shows the same tile. A tile that changed with the
        // selection read as a state of the server, and the gold bar already
        // marks the selected row.
        .child(tile_icon(s.chrome(), tiles::STAIRCASE_DOWN, TILE_SCALE))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(CELL / 2.0)
                .child(text(server_name(p)).key(format!("name-{}", p.id)).font(theme::strong()).color(c(PARCHMENT)).truncate())
                .child(
                    text(server_where(p))
                        .key(format!("where-{}", p.id))
                        .font(theme::small())
                        .color(c(PARCHMENT_DIM))
                        .truncate_middle(),
                ),
        )
        .child(
            el().h(3.0 * CELL)
                .px(CELL)
                .center()
                .radius(theme::RADIUS)
                .border(1.0, c(EDGE))
                .child(text(version_tag(p.version)).font(theme::small()).color(c(PARCHMENT_DIM))),
        )
        .on_press_tx(move |s: &mut State, tx: &mut Tx| connect(s, &id, tx));
    let profile = p.clone();
    let edit = button("Edit", Look::Quiet, &format!("edit-{}", p.id))
        .label(format!("Edit {}", server_name(p)))
        .h(7.0 * CELL)
        .px(3.0 * CELL)
        .radius(0.0)
        .focus_ring(1.0, -1.0, c(GOLD))
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 0.0, 1.0], c(EDGE))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| open_form(s, profile.clone(), false, tx));
    row().w_full().items_center().child(main).child(edit)
}

/// No servers yet: say what to add, and offer the one action.
fn empty_state() -> El {
    col()
        .key("empty")
        .w_full()
        .padding(3.0 * CELL)
        .gap(2.0 * CELL)
        .items_start()
        .border(1.0, c(EDGE))
        .border_dash(4.0, 4.0)
        .child(
            text(
                "No servers yet. Add nethack.alt.org or us.hardfought.org, or point one at a \
                 NetHack installed on this computer.",
            )
            .font(theme::body())
            .color(c(PARCHMENT_DIM))
            .wrap(),
        )
        .child(button("Add server", Look::Primary, "add-first").on_press_tx(add_server))
}

fn server_list(s: &State) -> El {
    let empty = s.profiles.is_empty();
    let head = row()
        .w_full()
        .h(4.0 * CELL)
        .justify_between()
        .items_center()
        .child(text("Servers").font(theme::section()).color(c(PARCHMENT)))
        // The empty state has its own button; two would compete.
        .children((!empty).then(|| button("Add server", Look::Secondary, "add-server").on_press_tx(add_server)));
    let body = if empty {
        // Nothing shows while the profiles load, so the empty state never
        // flashes up before a list.
        col().w_full().children(s.loaded.then(empty_state))
    } else {
        // The edge colour shows through one-point gaps between and around
        // the rows, so they read as one table.
        col().w_full().gap(1.0).padding(1.0).fill(c(EDGE)).children(s.profiles.iter().map(|p| server_row(s, p)))
    };
    let status = status_line(s.status.as_ref());
    // The prompt has no use until there is a server to click.
    let status = if status.is_empty() && !empty { "Click a server to connect.".to_string() } else { status };
    col()
        .gap(2.0 * CELL)
        .w_full()
        .child(head)
        .child(body)
        .children((!status.is_empty()).then(|| text(status).font(theme::hint()).color(c(PARCHMENT_DIM)).wrap()))
}

/// A link out of the app: dim text that turns gold on hover and focus. It
/// has no padding, so its text lines up with the column's edges.
fn link(label: &str, key: &str, url: &'static str) -> El {
    el().key(key.to_string())
        .role("link")
        .label(label)
        .focusable(true)
        .focus_ring(1.0, 2.0, c(GOLD))
        .cursor(Cursor::Pointer)
        .hover_group()
        .h(3.0 * CELL)
        .center_y()
        .child(text(label).font(theme::hint()).color(c(PARCHMENT_DIM)).group_color(c(GOLD)))
        .on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_url(url);
        })
}

/// Credits on the floor of the window: one link at each end, so no
/// separator is needed between them.
fn colophon() -> El {
    row()
        .w_full()
        .justify_between()
        .items_center()
        .child(link("Made by @statico", "author", AUTHOR_URL))
        .child(link("Source on GitHub", "source", REPO_URL))
}

/// The list and the form: one centred column that scrolls, under a band
/// kept clear for the macOS window buttons. The colophon stays on the
/// window's floor, outside the scroll, so it never floats up into a short
/// page or drops out of sight under a long one.
fn page(s: &State, k: &Kit, layer: &mut Vec<El>, inset: f32) -> El {
    let content = match s.screen {
        Screen::List => server_list(s),
        Screen::Edit => profile_form::view(s, k, layer),
    };
    let measure = || col().w_full().max_w(90.0 * CELL).self_center().px(3.0 * CELL);
    let column = measure()
        // The band already gives the top some air.
        .pt(if inset > 0.0 { 2.0 * CELL } else { 5.0 * CELL })
        .pb(4.0 * CELL)
        .gap(3.0 * CELL)
        .child(masthead(s))
        .children(s.update.as_ref().map(update_banner))
        .children(s.error.as_deref().map(error_banner))
        .child(content);
    col()
        .w_full()
        .h_full()
        .child(el().w_full().h(inset).window_drag())
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(column))
        // The rule runs the full width, so the page reads as scrolling
        // under a floor, not as cut off by a line in the column.
        .child(col().w_full().border_sides([1.0, 0.0, 0.0, 0.0], c(EDGE)).child(measure().py(CELL).child(colophon())))
}

/// The play screen: the bar, the banners, then the terminal with the
/// display panel beside it. `inset` is the room the macOS window buttons
/// take at the left of the bar.
fn play_screen(s: &State, play: &Play, inset: f32, k: &Kit, layer: &mut Vec<El>) -> El {
    let toggle = tiles_toggle(play.tiles_enabled).on_press(|s: &mut State| {
        if let Some(p) = &mut s.play {
            p.tiles_enabled = !p.tiles_enabled;
        }
    });
    let small = |label: &str, key: &str| button(label, Look::Secondary, key).h(3.0 * CELL).px(CELL);
    let bar = row()
        .w_full()
        .h(4.0 * CELL)
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 1.0, 0.0], c(EDGE))
        // The bar shares its row with the window buttons, so it moves the
        // window as a titlebar would.
        .window_drag()
        .pl(CELL + inset)
        .pr(CELL)
        .gap(2.0 * CELL)
        .items_center()
        // At 1x the tile sits inside the 32-point bar with space around it.
        // At 2x it fills the bar and touches the window edge.
        .child(tile_icon(s.chrome(), tiles::STAIRCASE_DOWN, 1))
        .child(text(server_name(&play.profile)).font(theme::body()).color(c(PARCHMENT)).nowrap())
        .child(
            el().grow(1.0)
                .min_w(0.0)
                .child(text(status_line(s.status.as_ref())).font(theme::hint()).color(c(PARCHMENT_DIM)).truncate()),
        )
        .child(row().gap(CELL).items_center()
            .child(toggle)
            .child(small("Display", "display").on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    p.show_display = !p.show_display;
                }
            }))
            .child(small("Spoilers", "spoilers").on_press_tx(|_: &mut State, tx: &mut Tx| {
                let _ = tx.open_url(SPOILERS_URL);
            }))
            .child(small("Disconnect", "disconnect").on_press(disconnect)));
    let body = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(terminal_area(s, play))
        .children(play.show_display.then(|| display_panel(play, k, layer)));
    if let Some(pasted) = &play.paste {
        paste_dialog(pasted, k, layer);
    }
    col()
        .w_full()
        .h_full()
        .child(bar)
        .children(play.banners().iter().map(banner))
        .child(body)
}

/// Asks before a paste goes to the game, and shows every character that
/// draws nothing, so a hidden newline or escape cannot slip through.
fn paste_dialog(pasted: &str, k: &Kit, layer: &mut Vec<El>) {
    let lines = pasted.lines().count().max(1);
    let chars = pasted.chars().count();
    let preview = col()
        .w_full()
        .shrink()
        .min_h(0.0)
        .max_h(40.0 * CELL)
        .scroll(ScrollSpec { stick_bottom: false })
        .fill(c(DEEP))
        .border(1.0, c(EDGE))
        .radius(theme::RADIUS)
        .padding(CELL)
        .child(text(paste_preview(pasted)).font(theme::body()).color(c(PARCHMENT)).wrap().w_full());
    let actions = row()
        .w_full()
        .justify_end()
        .gap(CELL)
        .child(button("Cancel", Look::Secondary, "paste-cancel").on_press(cancel_paste))
        .child(button("Send to game", Look::Primary, "paste-send").on_press(send_paste));
    Dialog::new("paste", "Paste into the game?")
        .open(true)
        .description(format!(
            "{chars} characters on {lines} line{}. Each one goes to the game as a key press. \
             · is a space, → a tab, ↵ a line break (sent as Return).",
            if lines == 1 { "" } else { "s" }
        ))
        .width(70.0 * CELL)
        .fit()
        .close_button(false)
        .on_close(cancel_paste)
        .child(col().w_full().shrink().min_h(0.0).px(2.0 * CELL).pb(2.0 * CELL).gap(2.0 * CELL).child(preview).child(actions))
        .build(k, layer);
}

fn on_paste(s: &mut State, text: &str, _tx: &mut Tx) {
    if let (Some(play), Some(_)) = (&mut s.play, &s.term) {
        if !text.is_empty() {
            play.paste = Some(text.to_string());
        }
    }
}

fn cancel_paste(s: &mut State) {
    if let Some(p) = &mut s.play {
        p.paste = None;
    }
}

fn send_paste(s: &mut State) {
    let Some(text) = s.play.as_mut().and_then(|p| p.paste.take()) else { return };
    if let Some(ctl) = &s.controller {
        let _ = ctl.write(paste_bytes(&text));
    }
}

/// The terminal, on deep, with a cell of space around it as in the web app.
fn terminal_area(s: &State, play: &Play) -> El {
    let mut area = el()
        .key(TERMINAL)
        .label("Game")
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(CELL)
        .fill(c(DEEP))
        // Pixel art has square corners, and nothing may draw past the edge.
        .clip_rounded(0.0)
        .on_key(terminal_key)
        .on_layout_tx(|s: &mut State, [_, _, w, h]: [f32; 4], tx: &mut Tx| {
            let (Some(play), Some(term)) = (&s.play, &mut s.term) else { return };
            term.set_area(w - 2.0 * CELL, h - 2.0 * CELL, tx.scale(), &play.profile, tx.clock());
            if std::mem::take(&mut term.wants_focus) {
                tx.focus(TERMINAL, false);
            }
            tx.request_poll();
        });
    if let Some(term) = &s.term {
        let tiles = play.tiles_enabled && s.sheets.contains_key(&play.profile.tileset_id);
        area = area.child(term.view(tiles));
    }
    area
}

/// The display controls. They change the open game at once and are saved
/// with its profile.
fn display_panel(play: &Play, k: &Kit, layer: &mut Vec<El>) -> El {
    let p = &play.profile;
    let width = 280.0 - 4.0 * CELL;
    let choices = font_choices(&p.font_family);
    let labels: Vec<String> = choices.iter().map(|f| font_label(f)).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let font = Select::new("Font", &label_refs)
        .label("Font")
        .appearance(SelectAppearance::Field)
        .fill()
        .current(Some(font_label(&p.font_family).as_str()))
        .open(play.font_open)
        .on_toggle(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.font_open = !p.font_open;
            }
        })
        .on_close(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.font_open = false;
            }
        })
        .on_choose(move |s: &mut State, v: &str, tx: &mut Tx| {
            let Some(stack) = choices.iter().find(|f| font_label(f) == v).cloned() else { return };
            if let Some(p) = &mut s.play {
                p.font_open = false;
            }
            set_display(s, tx.clock(), tx, |p| p.font_family = stack);
        })
        .build(k, layer)
        .h(4.0 * CELL);
    let slider = |label: &str, value: f32, range: std::ops::RangeInclusive<f32>, step: f32, unit: &str,
                  hint: Option<&str>, set: fn(&mut Profile, f32)| {
        let shown = format!("{}{unit}", fmt2(value));
        let head = row()
            .w_full()
            .justify_between()
            .child(text(label).font(theme::hint()).color(c(PARCHMENT)))
            .child(text(shown.clone()).font(theme::hint()).color(c(PARCHMENT_DIM)));
        let control = Slider::new(label, value)
            .range(range)
            .step(step)
            .label(label)
            .hide_label()
            .value_text(shown)
            .width(width)
            .on_change_tx(move |s: &mut State, v: f32, _done: bool, tx: &mut Tx| {
                set_display(s, tx.clock(), tx, |p| set(p, v));
            })
            .build(k);
        col().gap(CELL / 2.0).w_full().child(head).child(control).children(
            hint.map(|h| text(h).font(theme::small()).color(c(PARCHMENT_DIM)).wrap()),
        )
    };
    let size = slider("Font size", p.font_size as f32, 8.0..=48.0, 1.0, "px", None, |p, v| {
        p.font_size = v.round() as u32
    });
    let cell_w = slider(
        "Cell width",
        p.letter_spacing,
        0.0..=24.0,
        0.5,
        "",
        Some("Extra pixels per column. Widen until tiles stop looking squashed."),
        |p, v| p.letter_spacing = v,
    );
    let cell_h = slider(
        "Cell height",
        p.line_height,
        1.0..=2.5,
        0.05,
        "×",
        Some("Row height as a multiple of the font size."),
        |p, v| p.line_height = v,
    );
    let whole = col()
        .gap(CELL / 2.0)
        .w_full()
        .child(
            Checkbox::new(p.pixel_perfect)
                .label("Whole-pixel tiles")
                .on_toggle_tx(|s: &mut State, tx: &mut Tx| {
                    set_display(s, tx.clock(), tx, |p| p.pixel_perfect = !p.pixel_perfect);
                })
                .build(k),
        )
        .child(
            text(
                "Draws tiles at 1×, 2×, 3× their 16px art instead of stretching. Needs a cell at least \
                 16px each way, so raise the size or the cell width first.",
            )
            .font(theme::small())
            .color(c(PARCHMENT_DIM))
            .wrap(),
        );
    let head = row()
        .w_full()
        .justify_between()
        .items_center()
        .child(text("Display").font(theme::section()).color(c(PARCHMENT)))
        .child(button("×", Look::Quiet, "display-close").label("Close display settings").on_press(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.show_display = false;
            }
        }));
    col()
        .key("display-panel")
        .w(280.0)
        .h_full()
        .fill(c(PANEL))
        .border_sides([0.0, 0.0, 0.0, 1.0], c(EDGE))
        .padding(2.0 * CELL)
        .gap(2.0 * CELL)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(head)
        .child(col().gap(CELL / 2.0).w_full().child(text("Font").font(theme::hint()).color(c(PARCHMENT))).child(font))
        .child(size)
        .child(cell_w)
        .child(cell_h)
        .child(whole)
        .child(text("Saved with this server's profile.").font(theme::small()).color(c(PARCHMENT_DIM)).wrap())
}

/// The Tiles toggle. It is a quiet control: tiles are on nearly all the
/// time, and gold would then shout from the bar all game. On, it looks
/// pressed in; off, its text dims. Its label says the state too, for those
/// who cannot tell the two apart.
fn tiles_toggle(on: bool) -> El {
    el().key("tiles")
        .role("button")
        .label(if on { "Tiles: on" } else { "Tiles: off" })
        .focusable(true)
        .focus_ring(1.0, 2.0, c(GOLD))
        .cursor(Cursor::Pointer)
        .h(3.0 * CELL)
        .px(CELL)
        .center()
        .radius(theme::RADIUS)
        .fill(c(if on { PANEL_LIFT } else { PANEL }))
        .hover(c(PANEL_LIFT))
        .border(1.0, c(EDGE))
        .child(text("Tiles").font(theme::body().lh(20.0)).color(c(if on { PARCHMENT } else { PARCHMENT_DIM })))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let mut layer = Vec::new();
    let body = match &s.play {
        Some(play) => play_screen(s, play, cx.titlebar_inset(), &k, &mut layer),
        None => page(s, &k, &mut layer, theme::titlebar_inset(cx)),
    };
    rune_kit::root(el().w_full().h_full().fill(c(DEEP)).child(body), layer).on_paste(on_paste)
}

// ---- Scenes for headless snapshots --------------------------------------

fn sample_profiles() -> Vec<Profile> {
    let mut nao = new_profile("vanilla-3.6.7-16", 1);
    nao.name = "nethack.alt.org".into();
    nao.host = "nethack.alt.org".into();
    let mut hdf = new_profile("vanilla-5.0.0-16", 2);
    hdf.name = "Hardfought (US)".into();
    hdf.host = "us.hardfought.org".into();
    hdf.port = 2222;
    hdf.version = NetHackVersion::V50;
    let mut local = new_profile("vanilla-3.6.7-16", 3);
    local.name = "This computer".into();
    local.transport = Transport::Local;
    // Long on purpose: a path this long must not push the name out.
    local.command = "/Users/username/src/nethack/NetHack-3.7/build/install/games/lib/nethack".into();
    vec![nao, hdf, local]
}

fn scene_list(s: &mut State) {
    s.set_profiles(sample_profiles(), None);
}

fn scene_empty(s: &mut State) {
    s.set_profiles(Vec::new(), None);
}

fn scene_error(s: &mut State) {
    scene_list(s);
    s.error = Some("Could not connect to us.hardfought.org:22: connection refused".into());
}

fn scene_ssh_form(s: &mut State) {
    scene_list(s);
    s.form = Form::new(s.profiles[1].clone(), false);
    s.form.draft.tileset_id = "vanilla-3.6.7-16".into();
    s.form.password_saved = true;
    s.screen = Screen::Edit;
}

fn scene_local_form(s: &mut State) {
    scene_list(s);
    s.form = Form::new(s.profiles[2].clone(), false);
    s.form.check.problems = Some(vec![
        "Your ~/.nethackrc does not set OPTIONS=vt_tiledata.".into(),
        "This NetHack was built without TTY_TILES_ESCCODES.".into(),
    ]);
    s.screen = Screen::Edit;
}

/// The start of a real NetHack 5.0 game, recorded as `username` with
/// `examples/capture.rs`. It is read from the source tree, so the release
/// binary does not carry it.
const GAME_CAPTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/local-5.0-start.raw");

/// A game in progress, played from the recording through the same path as
/// a live session.
fn scene_play(s: &mut State) {
    scene_list(s);
    let mut p = s.profiles[1].clone();
    p.letter_spacing = 4.0;
    p.line_height = 1.2;
    s.status = Some(Status::Connected(p.host.clone()));
    s.term = Some(TermView::new(&p, measure_cell(&p, 2.0), 2.0, TermSize { cols: START_COLS, rows: START_ROWS }));
    s.play = Some(Play::new(p, 0.0));
    let bytes = std::fs::read(GAME_CAPTURE).unwrap_or_default();
    let items = crate::demux::Demuxer::new().feed(&bytes).into_iter().map(|i| (i, None)).collect();
    feed_stream(s, items, 0.0);
}

fn scene_play_ascii(s: &mut State) {
    scene_play(s);
    if let Some(p) = &mut s.play {
        p.tiles_enabled = false;
    }
}

fn scene_play_display(s: &mut State) {
    scene_play(s);
    if let Some(p) = &mut s.play {
        p.show_display = true;
    }
}

fn scene_play_banners(s: &mut State) {
    scene_play(s);
    if let Some(play) = &mut s.play {
        play.tiledata_hint = true;
        play.server_version = Some(ServerVersionSeen {
            text: "3.6.7".into(),
            version: Some(NetHackVersion::V36),
            warning: Some("The server runs NetHack 3.6.7, but this profile is set to 5.0.".into()),
        });
    }
}

fn scene_play_paste(s: &mut State) {
    scene_play(s);
    if let Some(p) = &mut s.play {
        p.paste = Some("#pray\nyes  \tnow\r\n\x1b[A\u{200b}done".into());
    }
}

fn scene_update(s: &mut State) {
    scene_list(s);
    s.update = Some(Release { version: "9.9.9".into(), url: format!("{REPO_URL}/releases/tag/v9.9.9") });
}

fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some((80.0 * CELL, 50.0 * CELL)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        poll: Some(poll),
        scenes: &[
            ("list", scene_list),
            ("empty", scene_empty),
            ("error", scene_error),
            ("ssh-form", scene_ssh_form),
            ("local-form", scene_local_form),
            ("play", scene_play),
            ("play-ascii", scene_play_ascii),
            ("play-display", scene_play_display),
            ("play-banners", scene_play_banners),
            ("play-paste", scene_play_paste),
            ("update", scene_update),
        ],
        ..AppSpec::new("NetHack Tiles Client", (1100.0, 760.0), || State::new(None), view)
    }
}

/// Opens the window and runs until it closes.
pub fn run() {
    let app = App::new(spec());
    let handle = app.handle();
    let for_init = handle.clone();
    app.init(move || State::new(Some(for_init)))
        // The window buttons sit in the play bar, so they are centred in its
        // 32 points instead of AppKit's own place a little higher.
        .chrome(Chrome { traffic_lights: Some((12.0, 9.0)), ..Chrome::DEFAULT })
        .on_key_capture(capture_key)
        .on_ime(on_ime)
        .on_focus(on_focus)
        .on_ready(move |_| {
            start_controller(handle.clone());
            let handle = handle.clone();
            std::thread::spawn(move || {
                if let Some(r) = update::check() {
                    handle.update(move |s, _| s.update = Some(r));
                }
            });
        })
        .run();
}

/// Makes the controller and its runtime away from the UI thread, then hands
/// both to the window. The runtime gets a thread of its own because the UI
/// thread belongs to the window's event loop.
fn start_controller(handle: AppHandle<State>) {
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(r) => r,
            Err(e) => return handle.update(move |s, _| s.error = Some(e.to_string())),
        };
        let events = handle.clone();
        let ui = Arc::new(move |event: UiEvent| events.update(move |s, tx| on_event(s, event, tx)));
        let made = Controller::new(runtime.handle().clone(), ui).map(|c| {
            let (profiles, last) = (c.profiles(), c.last_used());
            (Arc::new(c), profiles, last)
        });
        handle.update(move |s, _| match made {
            Ok((ctl, profiles, last)) => {
                s.controller = Some(ctl);
                s.set_profiles(profiles, last);
            }
            Err(e) => {
                s.error = Some(e);
                s.loaded = true;
            }
        });
        // The runtime drives the sessions for as long as the app runs.
        runtime.block_on(std::future::pending::<()>());
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::profiles::{MemorySecrets, ProfileStore};
    use crate::ui::model::CellMetrics;
    use std::sync::Mutex;
    use std::time::Instant;

    /// The screen text as the view draws it: each run at its column.
    fn visible(term: &TermView) -> String {
        let (cols, rows) = term.emu.size();
        let mut out = String::new();
        for r in 0..rows {
            let mut line: Vec<char> = vec![' '; cols];
            for run in term.runs(r) {
                for (i, ch) in run.text.chars().enumerate() {
                    line[run.col + i] = ch;
                }
            }
            out.extend(line);
            out.push('\n');
        }
        out
    }

    /// The whole path a game takes to the screen: a NetHack in a
    /// pseudo-terminal, the controller, `UiEvent::Stream`, the emulator, the
    /// view's runs and the tile layer. The "NetHack" here replays bytes a
    /// real NetHack 5.0 sent, so nothing in them is invented.
    #[test]
    fn a_local_game_reaches_the_screen() {
        let dir = std::env::temp_dir().join(format!("nhtiles-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("nethack");
        std::fs::write(&script, format!("#!/bin/sh\ncat '{GAME_CAPTURE}'\nsleep 1\n")).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

        let mut profile = Profile::new("local", "This computer");
        profile.transport = Transport::Local;
        profile.command = script.display().to_string();
        profile.version = NetHackVersion::V50;
        profile.tileset_id = "vanilla-5.0.0-16".into();
        let mut store = ProfileStore::load(dir.join("profiles.json"), Box::new(MemorySecrets::default())).unwrap();
        store.upsert(profile.clone()).unwrap();

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let ctl = Controller::with_store(runtime.handle().clone(), Arc::new(move |e| sink.lock().unwrap().push(e)), store)
            .unwrap();
        ctl.connect("local", START_COLS, START_ROWS).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !seen.lock().unwrap().iter().any(|e| matches!(e, UiEvent::Status(Status::Closed(_)))) {
            assert!(Instant::now() < deadline, "the session never closed: {:?}", seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&dir);

        let mut s = State::new(None);
        let metrics = CellMetrics::new(14.0, 8.4, 1.2, 2.0, 2.0);
        s.term = Some(TermView::new(&profile, metrics, 2.0, TermSize { cols: START_COLS, rows: START_ROWS }));
        s.play = Some(Play::new(profile, 0.0));
        let events: Vec<UiEvent> = seen.lock().unwrap().drain(..).collect();
        for event in events {
            if let UiEvent::Stream(items) = event {
                feed_stream(&mut s, items, 0.0);
            }
        }

        let term = s.term.as_mut().unwrap();
        let screen = visible(term);
        assert!(screen.contains("welcome to NetHack"), "{screen}");
        assert!(screen.contains("Dlvl:1"), "{screen}");
        assert!(screen.contains("|....@"), "{screen}");
        let sheet = s.sheets.get("vanilla-5.0.0-16").expect("the 5.0 sheet is bundled");
        assert_eq!(term.paint(Some(("vanilla-5.0.0-16", sheet)), false), None, "the sheet must match");
        assert!(term.drawn > 50, "only {} tiles drawn", term.drawn);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use rune::{ElementInfo, Env};

    /// The text element keyed `<prefix>-<id>` in the row whose name is `name`.
    fn in_row(all: &[ElementInfo], prefix: &str, name: &str) -> ElementInfo {
        let id = all
            .iter()
            .find_map(|e| (e.text.as_deref() == Some(name)).then(|| e.key.clone()).flatten())
            .and_then(|k| k.strip_prefix("name-").map(str::to_string))
            .unwrap_or_else(|| panic!("no name {name}"));
        all.iter().find(|e| e.key.as_deref() == Some(&format!("{prefix}-{id}"))).cloned().expect("no such key")
    }

    /// NetHack moves the cursor on every turn. A cursor that springs from its
    /// old cell to its new one draws the eye away from the map, so it must
    /// land at once, even in a commit that animates.
    #[test]
    fn the_cursor_lands_at_once() {
        let mut rt = App::new(spec()).headless_runtime((1100.0, 760.0), Env::new(false, 1.0));
        rt.update(|s, _| scene_play(s));
        rt.frame(0.0);
        rt.update(|s, tx| {
            tx.animated();
            let items = crate::demux::Demuxer::new().feed(b"\x1b[20;70H").into_iter().map(|i| (i, None)).collect();
            feed_stream(s, items, 0.0);
        });
        rt.frame(0.016);
        let cursor = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("term-cursor")).expect("no cursor");
        assert_eq!(cursor.rect, cursor.target, "the cursor is still travelling");
    }

    /// A long local command must give way to the server's name: at the
    /// minimum window width the name shows in full, and the path is cut.
    #[test]
    fn a_long_path_never_cuts_the_name() {
        let mut rt = App::new(spec()).headless_runtime((80.0 * CELL, 600.0), Env::new(false, 1.0));
        rt.update(|s, _| scene_list(s));
        rt.frame(0.0);
        let all = rt.elements();
        assert!(!in_row(&all, "name", "This computer").text_cut, "the name is cut");
        assert!(in_row(&all, "where", "This computer").text_cut, "the path fits, so the test proves nothing");
    }
}
