//! The profile form: one server, or this computer's NetHack.

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit, Select, SelectAppearance, TextInput};

use crate::glyph::NetHackVersion;
use crate::profiles::{Profile, Transport};
use crate::ui::app::{State, background, button, Look};
use crate::ui::model::{FormText, SETUP_CHECK_DEBOUNCE_S, SetupCheck, set_version, version_label, version_mismatch};
use crate::ui::theme::{self, BLOOD, BLOOD_INK, CELL, EDGE, MOSS, PANEL, PARCHMENT, PARCHMENT_DIM, c};

const SSH_LABEL: &str = "A public server, over SSH";
const LOCAL_LABEL: &str = "NetHack installed on this computer";
const VERSIONS: [NetHackVersion; 2] = [NetHackVersion::V36, NetHackVersion::V50];

/// The form's own state. Text fields keep their text while it is typed, and
/// the draft takes it only on Save; choices go straight into the draft.
pub struct Form {
    pub draft: Profile,
    pub is_new: bool,
    pub name: TextEdit,
    pub command: TextEdit,
    pub host: TextEdit,
    pub port: TextEdit,
    pub ssh_user: TextEdit,
    pub game_user: TextEdit,
    pub password: TextEdit,
    pub font: TextEdit,
    pub size: TextEdit,
    pub zoom: TextEdit,
    /// True when the keychain has a password for this profile. The field
    /// stays empty either way: an empty field on Save means "unchanged".
    pub password_saved: bool,
    /// The fields that failed the last Save, by [`FormText`] name.
    pub invalid: Vec<&'static str>,
    /// The select whose menu is open.
    pub open: Option<&'static str>,
    pub check: SetupCheck,
}

impl Form {
    pub fn new(draft: Profile, is_new: bool) -> Self {
        let t = FormText::from_profile(&draft);
        Form {
            name: TextEdit::new(&t.name),
            command: TextEdit::new(&t.command),
            host: TextEdit::new(&t.host),
            port: TextEdit::new(&t.port),
            ssh_user: TextEdit::new(&t.ssh_user),
            game_user: TextEdit::new(&t.game_user),
            password: TextEdit::new(""),
            font: TextEdit::new(&t.font_family),
            size: TextEdit::new(&t.font_size),
            zoom: TextEdit::new(&t.scale),
            draft,
            is_new,
            password_saved: false,
            invalid: Vec::new(),
            open: None,
            check: SetupCheck::default(),
        }
    }

    pub fn text(&self) -> FormText {
        FormText {
            name: self.name.text.clone(),
            command: self.command.text.clone(),
            host: self.host.text.clone(),
            port: self.port.text.clone(),
            ssh_user: self.ssh_user.text.clone(),
            game_user: self.game_user.text.clone(),
            font_family: self.font.text.clone(),
            font_size: self.size.text.clone(),
            scale: self.zoom.text.clone(),
        }
    }

    pub fn is_local(&self) -> bool {
        self.draft.transport == Transport::Local
    }
}

/// Asks for a setup check once typing stops. Only a local game has a setup
/// this machine can check.
pub fn request_check(s: &mut State, tx: &mut Tx) {
    if s.form.is_local() {
        s.form.check.request(tx.clock());
        tx.wake_after(Duration::from_secs_f64(SETUP_CHECK_DEBOUNCE_S));
    }
}

/// Starts the setup check when its wait is over. `check_setup` reads the
/// whole NetHack binary, so it runs off the UI thread, and an answer for a
/// command that has since changed is dropped.
pub fn poll_check(s: &mut State, now: f64) {
    let Some(attempt) = s.form.check.start(now) else { return };
    let command = s.form.command.text.trim().to_string();
    background(s, move || crate::local::check_setup(&command), move |s, problems, _| {
        s.form.check.answer(attempt, problems);
    });
}

/// Labels are quieter than what is typed into the field under them.
fn label(t: &str) -> El {
    text(t).font(theme::small()).color(c(PARCHMENT_DIM))
}

fn hint(t: &str) -> El {
    text(t).font(theme::hint()).color(c(PARCHMENT_DIM)).wrap()
}

/// A label over a control, the form's one field layout.
fn field(name: &str, control: El) -> El {
    col().gap(CELL / 2.0).w_full().child(label(name)).child(control)
}

fn input(
    edit: &TextEdit,
    key: &'static str,
    invalid: bool,
    access: fn(&mut State) -> &mut TextEdit,
) -> TextInput {
    TextInput::new(edit)
        .label(key)
        .width(None)
        .height(theme::FIELD_H)
        .text_style(theme::body().lh(20.0))
        .invalid(invalid)
        .on_edit(move |s: &mut State| access(s))
}

/// A select that fills its column and closes the others' menus.
fn select(s: &State, key: &'static str, options: &[&str], current: &str) -> Select {
    Select::new(key, options)
        .label(key)
        .appearance(SelectAppearance::Field)
        .fill()
        .current(Some(current))
        .open(s.form.open == Some(key))
        .on_toggle(move |s: &mut State| s.form.open = if s.form.open == Some(key) { None } else { Some(key) })
        .on_close(|s: &mut State| s.form.open = None)
}

/// Builds a select at [`theme::FIELD_H`], the height of the text fields and
/// buttons beside it. The kit draws a field select 28 points tall and has
/// no setting for it, so the height is set on the trigger that `build`
/// gives back. The menu anchors to the trigger as laid out, so it still
/// opens flush under the taller box. Build every select through this.
fn build_select(sel: Select, k: &Kit, layer: &mut Vec<El>) -> El {
    sel.build(k, layer).h(theme::FIELD_H)
}

/// One part of the form in a panel. The form is long, and a box shows at a
/// glance which fields belong together; the deep fields sink into it.
fn group(title: &str, children: Vec<El>) -> El {
    col()
        .gap(2.0 * CELL)
        .w_full()
        .padding(2.0 * CELL)
        .fill(c(PANEL))
        .border(1.0, c(EDGE))
        .radius(theme::RADIUS)
        .child(text(title).font(theme::section()).color(c(PARCHMENT)))
        .children(children)
}

/// Two or three fields side by side; `narrow` ones keep a fixed width.
fn fields_row(cells: Vec<(El, Option<f32>)>) -> El {
    row().gap(2.0 * CELL).w_full().children(cells.into_iter().map(|(e, w)| match w {
        Some(w) => el().w(w).child(e),
        None => el().grow(1.0).min_w(0.0).child(e),
    }))
}

fn version_select(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let labels = VERSIONS.map(version_label);
    field(
        "NetHack version",
        build_select(
            select(s, "NetHack version", &labels, version_label(s.form.draft.version)).on_choose(
                |s: &mut State, v: &str, _: &mut Tx| {
                    if let Some(version) = VERSIONS.into_iter().find(|x| version_label(*x) == v) {
                        set_version(&mut s.form.draft, version, &s.manifests);
                    }
                    s.form.open = None;
                },
            ),
            k,
            layer,
        ),
    )
}

/// What the setup check found. Nothing until it answers, so "Ready" is never
/// a guess.
fn setup_result(check: &SetupCheck) -> Option<El> {
    let problems = check.problems.as_ref()?;
    if problems.is_empty() {
        return Some(
            text("Ready for tiles: this NetHack sends tile data, and your options turn it on.")
                .font(theme::hint())
                .color(c(MOSS))
                .wrap(),
        );
    }
    Some(
        col().gap(CELL / 2.0).pl(1.5 * CELL).border_sides([0.0, 0.0, 0.0, 2.0], c(BLOOD)).children(
            problems.iter().map(|p| text(p.clone()).font(theme::hint()).color(c(PARCHMENT)).wrap()),
        ),
    )
}

fn connection(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let f = &s.form;
    let bad = |name| f.invalid.contains(&name);
    let transport = field(
        "Where the game runs",
        build_select(
            select(s, "Where the game runs", &[SSH_LABEL, LOCAL_LABEL], if f.is_local() { LOCAL_LABEL } else { SSH_LABEL })
                .on_choose(|s: &mut State, v: &str, tx: &mut Tx| {
                    s.form.draft.transport = if v == LOCAL_LABEL { Transport::Local } else { Transport::Ssh };
                    s.form.open = None;
                    request_check(s, tx);
                }),
            k,
            layer,
        ),
    );
    let name = field(
        "Name",
        input(&f.name, "Name", bad("name"), |s| &mut s.form.name)
            .placeholder(if f.is_local() { "This computer" } else { "nethack.alt.org" })
            .build(k),
    );
    let mut children = vec![name, transport];
    if f.is_local() {
        let command = field(
            "Command",
            input(&f.command, "Command", false, |s| &mut s.form.command)
                .placeholder("Leave empty to find NetHack automatically")
                .on_change(request_check)
                .build(k),
        );
        children.push(fields_row(vec![(command, None), (version_select(s, k, layer), Some(24.0 * CELL))]));
        children.push(hint(
            "Tiles are a compile-time option in NetHack, and most packaged builds are made \
             without it. Such a build plays fine here, in ASCII. It just never sends any tile data.",
        ));
        children.extend(setup_result(&f.check));
    } else {
        let host = field(
            "Host",
            input(&f.host, "Host", bad("host"), |s| &mut s.form.host).placeholder("nethack.alt.org").build(k),
        );
        let port = field("Port", input(&f.port, "Port", bad("port"), |s| &mut s.form.port).build(k));
        let user = field(
            "SSH user",
            input(&f.ssh_user, "SSH user", bad("ssh_user"), |s| &mut s.form.ssh_user).placeholder("nethack").build(k),
        );
        children.push(fields_row(vec![(host, None), (port, Some(12.0 * CELL))]));
        children.push(fields_row(vec![(user, None), (version_select(s, k, layer), Some(24.0 * CELL))]));
        children.push(hint("Everyone shares one SSH user on these servers. Your own account is the game login below."));
    }
    group("Connection", children)
}

fn account(s: &State, k: &Kit) -> El {
    let f = &s.form;
    let user = field("Username", input(&f.game_user, "Username", false, |s| &mut s.form.game_user).build(k));
    let password = field(
        "Password",
        input(&f.password, "Password", false, |s| &mut s.form.password)
            .secure()
            .placeholder(if f.password_saved { "Saved in your keychain" } else { "Not saved" })
            .build(k),
    );
    group(
        "Account",
        vec![
            fields_row(vec![(user, None), (password, None)]),
            hint(
                "Both are typed for you at the server's login prompt. The password goes to your \
                 operating system's keychain, never to the config file. Leave them empty to log in by hand.",
            ),
        ],
    )
}

fn display(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let f = &s.form;
    let bad = |name| f.invalid.contains(&name);
    let names: Vec<&str> = s.manifests.iter().map(|m| m.name.as_str()).collect();
    let current = s.manifests.iter().find(|m| m.id == f.draft.tileset_id).map_or("", |m| m.name.as_str());
    let tileset = field(
        "Tileset",
        build_select(
            select(s, "Tileset", &names, current).on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                if let Some(m) = s.manifests.iter().find(|m| m.name == v) {
                    s.form.draft.tileset_id = m.id.clone();
                }
                s.form.open = None;
            }),
            k,
            layer,
        ),
    );
    let font = field("Font", input(&f.font, "Font", false, |s| &mut s.form.font).build(k));
    let size = field("Size", input(&f.size, "Size", bad("font_size"), |s| &mut s.form.size).build(k));
    let zoom = field("Zoom", input(&f.zoom, "Zoom", bad("scale"), |s| &mut s.form.zoom).build(k));
    let mut children = vec![tileset, fields_row(vec![(font, None), (size, Some(12.0 * CELL)), (zoom, Some(12.0 * CELL))])];
    if let Some(warning) = version_mismatch(&f.draft, &s.manifests) {
        children.push(text(warning).font(theme::hint()).color(c(theme::GOLD)).wrap());
    }
    children.push(hint("Zoom multiplies the font size. Tiles follow the cell."));
    group("Display", children)
}

fn state_log(s: &State, k: &Kit) -> El {
    let f = &s.form;
    let enabled = Checkbox::new(f.draft.state_log_enabled)
        .label("Write game state to a folder")
        .on_toggle(|s: &mut State| s.form.draft.state_log_enabled = !s.form.draft.state_log_enabled)
        .build(k);
    let dir = &f.draft.state_log_directory;
    let shown = el()
        .grow(1.0)
        .min_w(0.0)
        .h(theme::FIELD_H)
        .px(CELL)
        .center_y()
        .radius(theme::RADIUS)
        .fill(c(theme::DEEP))
        .border(1.0, c(EDGE))
        .child(if dir.is_empty() {
            text("Not set").font(theme::body().lh(20.0)).color(c(PARCHMENT_DIM))
        } else {
            text(dir.clone()).font(theme::body().lh(20.0)).color(c(PARCHMENT)).truncate()
        });
    let choose = button("Choose folder", Look::Secondary, "choose-folder").on_press_tx(|_: &mut State, tx: &mut Tx| {
        let options = rune::FileDialogOptions { title: "State log folder".into(), ..Default::default() };
        tx.open_folder(options, |s: &mut State, answer, _| {
            if let Ok(Some(path)) = answer {
                s.form.draft.state_log_directory = path.display().to_string();
            }
        });
    });
    group(
        "State log",
        vec![
            enabled,
            field("Folder", row().gap(2.0 * CELL).w_full().items_center().child(shown).child(choose)),
            hint(
                "A live dump of the screen, messages, level, inventory and dungeon overview, \
                 for an LLM to read. Nothing extra appears in the game.",
            ),
        ],
    )
}

fn actions(s: &State) -> El {
    let mut bar = row().w_full().gap(CELL).items_center().pt(CELL);
    if !s.form.is_new {
        bar = bar.child(button("Delete profile", Look::Danger, "delete").on_press_tx(crate::ui::app::delete_profile));
    }
    bar.child(el().grow(1.0))
        .child(button("Cancel", Look::Secondary, "cancel").on_press(|s: &mut State| s.screen = crate::ui::app::Screen::List))
        .child(button("Save profile", Look::Primary, "save").on_press_tx(crate::ui::app::save_profile))
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let title = if s.form.is_new { "Add server" } else { "Edit server" };
    let invalid = (!s.form.invalid.is_empty())
        .then(|| text("Check the fields marked in red.").font(theme::hint()).color(c(BLOOD_INK)));
    col()
        .gap(3.0 * CELL)
        .w_full()
        .child(text(title).font(theme::title()).color(c(PARCHMENT)))
        .child(connection(s, k, layer))
        .child(account(s, k))
        .child(display(s, k, layer))
        .child(state_log(s, k))
        .children(invalid)
        .child(actions(s))
}
