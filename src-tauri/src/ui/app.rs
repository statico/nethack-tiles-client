//! The window: state, screens, and the link to the controller.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::{App, AppHandle, AppSpec, Cursor, Cx, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::controller::{Controller, Status, UiEvent, bundled_tilesets};
use crate::glyph::NetHackVersion;
use crate::profiles::{Profile, Transport};
use crate::tileset::{Tileset, TilesetManifest};
use crate::ui::model::{
    Banner, Play, ServerVersionSeen, TILEDATA_GRACE_S, Tone, new_profile, password_to_save, pick_selected,
    server_name, server_where, status_line, tiles, version_tag,
};
use crate::ui::profile_form::{self, Form};
use crate::ui::theme::{
    self, BLOOD, BLOOD_INK, CELL, DEEP, EDGE, GOLD, PANEL, PANEL_LIFT, PARCHMENT, PARCHMENT_DIM, STONE, TILE_SCALE, c,
};
use crate::ui::tile_icon::{Sheet, tile_icon};

const AUTHOR_URL: &str = "https://github.com/statico";
const REPO_URL: &str = "https://github.com/statico/nethack-tiles-client";
/// The sheet the window's own tiles come from. The indices in
/// [`tiles`] are 3.6.7 numbers, whatever sheet the game uses.
const CHROME_SHEET: &str = "vanilla-3.6.7-16";
/// The terminal size the session starts with, until the terminal view (D2)
/// measures the window.
const START_COLS: u32 = 80;
const START_ROWS: u32 = 24;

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
    pub error: Option<String>,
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
            error,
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

fn on_event(s: &mut State, event: UiEvent, _tx: &mut Tx) {
    match event {
        UiEvent::Stream(_items) => {
            // D2: feed `_items` to the terminal emulator and the tile layer.
        }
        UiEvent::Status(status) => {
            if let Status::Error(e) = &status {
                s.error = Some(e.clone());
            }
            if matches!(status, Status::Closed(_)) {
                flush_display(s);
                s.play = None;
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

fn poll(s: &mut State, now: f64, _tx: &mut Tx) -> bool {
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
    s.play = Some(Play::new(profile, tx.clock()));
}

fn disconnect(s: &mut State) {
    // A change made a moment before quitting is still worth keeping.
    flush_display(s);
    if let Some(ctl) = &s.controller {
        let _ = ctl.disconnect();
    }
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
    with_controller(s, move |c| c.save_profile(profile, None), |_, _, _| {});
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

/// One server: the door tile when selected, a wall when not; the name over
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
        .child(tile_icon(s.chrome(), if on { tiles::OPEN_DOOR } else { tiles::VERTICAL_WALL }, TILE_SCALE))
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

/// The play screen without the terminal: D2 puts the terminal in the deep
/// area under the bar and the banners.
fn play_screen(s: &State, play: &Play) -> El {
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
        .px(CELL)
        .gap(2.0 * CELL)
        .items_center()
        // At 1x the tile sits inside the 32-point bar with space around it.
        // At 2x it fills the bar and touches the window edge.
        .child(tile_icon(s.chrome(), tiles::OPEN_DOOR, 1))
        .child(text(server_name(&play.profile)).font(theme::body()).color(c(PARCHMENT)))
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
            .child(small("Disconnect", "disconnect").on_press(disconnect)));
    // D2: the terminal and its tile layer fill this area. It draws with
    // `s.sheets[&play.profile.tileset_id]`, honours `play.tiles_enabled`,
    // sets `play.sheet_mismatch` on an out-of-range tile, and shows the
    // display controls when `play.show_display` is set.
    let deep = el().key("terminal-area").w_full().grow(1.0).fill(c(DEEP));
    col()
        .w_full()
        .h_full()
        .child(bar)
        .children(play.banners().iter().map(banner))
        .child(deep)
}

/// The Tiles toggle: gold when the tiles show. Its label says the state
/// too, for those who cannot tell the colours apart.
fn tiles_toggle(on: bool) -> El {
    let ink = if on { GOLD } else { PARCHMENT_DIM };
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
        .fill(c(PANEL))
        .hover(c(PANEL_LIFT))
        .border(1.0, c(if on { GOLD } else { EDGE }))
        .child(text("Tiles").font(theme::body().lh(20.0)).color(c(ink)))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let mut layer = Vec::new();
    let body = match &s.play {
        Some(play) => play_screen(s, play),
        None => page(s, &k, &mut layer, theme::titlebar_inset(cx)),
    };
    rune_kit::root(el().w_full().h_full().fill(c(DEEP)).child(body), layer)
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

fn scene_play(s: &mut State) {
    scene_list(s);
    let p = s.profiles[1].clone();
    s.status = Some(Status::Connected(p.host.clone()));
    let mut play = Play::new(p, 0.0);
    play.tiledata_hint = true;
    play.server_version = Some(ServerVersionSeen {
        text: "3.6.7".into(),
        version: Some(NetHackVersion::V36),
        warning: Some("The server runs NetHack 3.6.7, but this profile is set to 5.0.".into()),
    });
    s.play = Some(play);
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
        .on_focus(on_focus)
        .on_ready(move |_| start_controller(handle.clone()))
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

#[cfg(test)]
mod tests {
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
