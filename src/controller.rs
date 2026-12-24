//! The seam between the UI and the backend modules.
//!
//! The UI calls methods on [`Controller`]. Everything that happens later, on
//! the network or in the game, comes back as a [`UiEvent`] through the
//! [`UiSender`] the UI gave. The sender runs on a runtime worker thread, so the
//! UI must queue the event and wake its own thread there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::autologin::{AutoLogin, AutoLoginState};
use crate::banner::{ServerVersion, VersionWatch};
use crate::debuglog::{file_from_env, TileDebugLog};
use crate::demux::{Demuxer, StreamItem, TileEvent};
use crate::glyph::{GlyphFlags, NetHackVersion};
use crate::local::{self, LocalConfig};
use crate::profiles::{KeyringSecrets, Profile, ProfileStore, Transport, WithLegacy};
use crate::session::{Session, SessionEvent};
use crate::ssh::{self, SshConfig};
use crate::statelog;
use crate::tileset::{Tileset, TilesetManifest};

/// The tilesets shipped with the app, one per supported NetHack line.
///
/// Embedded so that dev runs and packaged builds resolve them identically.
/// Regenerate with `tiles2png` (see `README.md`).
///
/// There has to be one per version: tile indices are positional, and the two
/// releases number them differently, so a 3.6.7 sheet on a 5.0 server draws
/// the wrong picture for nearly every glyph. Index 1469 is "unexplored" on 5.0
/// and "statue of thug" on 3.6.7, which is what a whole map of the wrong
/// pairing looks like.
const BUNDLED_TILESETS: &[(&str, &[u8])] = &[
    (
        include_str!("../tiles/vanilla-3.6.7-16.json"),
        include_bytes!("../tiles/vanilla-3.6.7-16.png"),
    ),
    (
        include_str!("../tiles/vanilla-5.0.0-16.json"),
        include_bytes!("../tiles/vanilla-5.0.0-16.png"),
    ),
];

/// The bundled tilesets by id. The window also cuts its own tiles from
/// them, and it must draw before the controller exists.
pub fn bundled_tilesets() -> Result<HashMap<String, Tileset>, String> {
    let mut tilesets = HashMap::new();
    for (manifest_json, png) in BUNDLED_TILESETS {
        let manifest: TilesetManifest =
            serde_json::from_str(manifest_json).map_err(|e| e.to_string())?;
        let id = manifest.id.clone();
        let tileset = Tileset::load(manifest, png.to_vec())
            .map_err(|e| format!("the bundled tileset {id} is unusable: {e}"))?;
        tilesets.insert(id, tileset);
    }
    Ok(tilesets)
}

/// Something the UI must react to.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    /// Demultiplexed output, in order. A `GlyphStart` carries its flags
    /// decoded: the `MG_*` bit layout differs between NetHack versions, and
    /// that table lives in [`crate::glyph`] alone. Other items carry `None`.
    Stream(Vec<(StreamItem, Option<GlyphFlags>)>),
    Status(Status),
    /// The first tile escape code of the session arrived. Sent once.
    TiledataSeen,
    /// The server's startup banner named its NetHack release. Sent once.
    ServerVersion {
        /// The version as printed, e.g. `5.0.0-0`.
        text: String,
        /// The tile ordering it uses, or `None` if this app has no sheet for it.
        version: Option<NetHackVersion>,
        /// What to tell the player, or `None` if the profile was right.
        warning: Option<String>,
    },
}

/// Connection state for the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting(String),
    Connected(String),
    /// Progress or advisory text; does not change the connected state.
    Info(String),
    Error(String),
    Closed(Option<String>),
}

/// Where the controller sends [`UiEvent`]s. It is called from runtime worker
/// threads, so it must queue the event and wake the UI thread.
pub type UiSender = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// The slot for the one live session. Shared with the task that reads the
/// session, which empties it when the session ends.
type SessionSlot = Arc<Mutex<Option<Session>>>;

pub struct Controller {
    runtime: Handle,
    ui: UiSender,
    profiles: Arc<Mutex<ProfileStore>>,
    /// Loaded tilesets by id. Only the bundled ones exist.
    tilesets: HashMap<String, Tileset>,
    session: SessionSlot,
}

impl Controller {
    /// Opens the profile store and keychain this machine uses. The paths and
    /// the keychain service derive from the bundle identifier
    /// `io.statico.nethack-tiles` (see `profiles.rs`).
    pub fn new(runtime: Handle, ui: UiSender) -> Result<Self, String> {
        let path = ProfileStore::default_path().map_err(|e| e.to_string())?;
        // The bundle identifier changed, which moved both the config directory
        // and the keychain service. Neither is worth making anyone set their
        // servers up again over.
        if let Ok(legacy) = ProfileStore::legacy_path() {
            if let Err(e) = ProfileStore::adopt_legacy(&path, &legacy) {
                log::warn!("could not adopt the profiles from the previous version: {e}");
            }
        }
        let secrets = WithLegacy::new(
            Box::new(KeyringSecrets::default()),
            Box::new(KeyringSecrets::legacy()),
        );
        let store = ProfileStore::load(path, Box::new(secrets)).map_err(|e| e.to_string())?;
        let first_run = store.is_first_run();
        let controller = Self::with_store(runtime, ui, store)?;

        // Nobody's first run should start on an empty screen: offer the two
        // public servers, already pointed at a matching tile sheet, plus this
        // machine's own NetHack if it has one.
        if first_run {
            let installed = local::find();
            let local_game = installed.as_deref().map(|command| {
                // Ask the binary rather than guess: tile indices are
                // positional, so the wrong sheet draws the wrong picture for
                // nearly every glyph.
                let version = local::probe_version(command).unwrap_or_default();
                (command, version)
            });
            let mut store = controller.profiles.lock().unwrap();
            for mut profile in crate::profiles::default_profiles(local_game) {
                profile.tileset_id = sheet_for_version(&controller.tilesets, profile.version);
                if let Err(e) = store.upsert(profile) {
                    log::warn!("could not write the default profiles: {e}");
                }
            }
        }
        Ok(controller)
    }

    /// A controller over a given store. Tests use it to stay off the real
    /// config file and keychain.
    pub fn with_store(runtime: Handle, ui: UiSender, store: ProfileStore) -> Result<Self, String> {
        Ok(Controller {
            runtime,
            ui,
            profiles: Arc::new(Mutex::new(store)),
            tilesets: bundled_tilesets()?,
            session: Arc::new(Mutex::new(None)),
        })
    }

    pub fn profiles(&self) -> Vec<Profile> {
        self.profiles.lock().unwrap().profiles().to_vec()
    }

    pub fn last_used(&self) -> Option<String> {
        self.profiles
            .lock()
            .unwrap()
            .last_used()
            .map(str::to_string)
    }

    /// Saves a profile. `password` is stored in the OS keychain, never in the
    /// config file; passing `None` leaves any existing password untouched.
    pub fn save_profile(&self, profile: Profile, password: Option<String>) -> Result<(), String> {
        let mut store = self.profiles.lock().unwrap();
        let id = profile.id.clone();
        store.upsert(profile).map_err(|e| e.to_string())?;
        if let Some(password) = password {
            store
                .set_password(&id, &password)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn delete_profile(&self, id: &str) -> Result<(), String> {
        self.profiles
            .lock()
            .unwrap()
            .remove(id)
            .map_err(|e| e.to_string())
    }

    /// Whether a password is on file, so the UI can show "saved" without
    /// reading the secret back. Keychain I/O can block: call it off the UI
    /// thread.
    pub fn has_saved_password(&self, id: &str) -> Result<bool, String> {
        let store = self.profiles.lock().unwrap();
        Ok(store.password(id).map_err(|e| e.to_string())?.is_some())
    }

    /// The tileset manifests, sorted by name for the picker.
    pub fn tilesets(&self) -> Vec<TilesetManifest> {
        let mut manifests: Vec<_> = self
            .tilesets
            .values()
            .map(|t| t.manifest().clone())
            .collect();
        manifests.sort_by(|a, b| a.name.cmp(&b.name));
        manifests
    }

    pub fn tileset(&self, id: &str) -> Result<&Tileset, String> {
        self.tilesets
            .get(id)
            .ok_or_else(|| format!("no tileset with id {id:?}"))
    }

    /// Starts a session for a profile. Returns at once: the connection
    /// itself runs on the runtime, and its outcome arrives as
    /// [`UiEvent::Status`].
    pub fn connect(&self, profile_id: &str, cols: u32, rows: u32) -> Result<(), String> {
        if self.session.lock().unwrap().is_some() {
            return Err("already connected -- disconnect first".into());
        }
        let profile = self
            .profiles
            .lock()
            .unwrap()
            .get(profile_id)
            .ok_or_else(|| format!("no profile with id {profile_id:?}"))?
            .clone();
        let tile_count = self
            .tilesets
            .get(&profile.tileset_id)
            .map(|t| t.manifest().tile_count)
            .unwrap_or(0);

        let ui = self.ui.clone();
        let profiles = self.profiles.clone();
        let slot = self.session.clone();
        self.runtime.spawn(async move {
            let local = profile.transport == Transport::Local;
            let status = |s| ui(UiEvent::Status(s));
            status(Status::Connecting(if local {
                describe_local(&profile)
            } else {
                format!("{}:{}", profile.host, profile.port)
            }));

            // Read whenever there is a prompt that could want it; whether it
            // gets typed is `autologin_for`'s decision.
            let password = if local {
                Ok(None)
            } else {
                profiles
                    .lock()
                    .unwrap()
                    .password(&profile.id)
                    .map_err(|e| e.to_string())
            };

            let (tx, rx) = mpsc::unbounded_channel();
            let session = match &password {
                Err(e) => Err(e.clone()),
                Ok(_) if local => start_local(&profile, cols, rows, tx),
                Ok(_) => {
                    let mut config =
                        SshConfig::dgamelaunch(&profile.host, profile.port, &profile.ssh_user);
                    config.cols = cols;
                    config.rows = rows;
                    ssh::connect(config, tx).await.map_err(|e| e.to_string())
                }
            };
            let session = match session {
                Ok(session) => session,
                Err(message) => return status(Status::Error(message)),
            };
            let autologin = autologin_for(&profile, password.unwrap_or_default());

            *slot.lock().unwrap() = Some(session.clone());
            status(Status::Connected(if local {
                describe_local(&profile)
            } else {
                profile.host.clone()
            }));

            if let Err(e) = profiles.lock().unwrap().set_last_used(&profile.id) {
                log::warn!("could not record the last used profile: {e}");
            }
            if profile.state_log_enabled && !profile.state_log_directory.is_empty() {
                let dir = std::path::Path::new(&profile.state_log_directory);
                if let Err(e) = statelog::clear(dir) {
                    log::warn!("could not clear the state log at {}: {e}", dir.display());
                }
            }

            consume_session(
                ui,
                rx,
                session,
                autologin,
                profile.version,
                tile_count,
                slot,
            )
            .await;
        });
        Ok(())
    }

    /// The live session, for writes and resizes from the UI.
    pub fn session(&self) -> Option<Session> {
        self.session.lock().unwrap().clone()
    }

    /// Sends raw bytes. Bytes, not a string: NetHack's meta commands are one
    /// byte with the eighth bit set, which UTF-8 cannot carry.
    pub fn write(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.with_session(|s| s.write(bytes))
    }

    pub fn resize(&self, cols: u32, rows: u32) -> Result<(), String> {
        self.with_session(|s| s.resize(cols, rows))
    }

    pub fn disconnect(&self) -> Result<(), String> {
        match self.session.lock().unwrap().take() {
            Some(s) => s.disconnect().map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }

    fn with_session(
        &self,
        f: impl FnOnce(&Session) -> Result<(), crate::session::Disconnected>,
    ) -> Result<(), String> {
        let guard = self.session.lock().unwrap();
        let session = guard.as_ref().ok_or("not connected")?;
        f(session).map_err(|e| e.to_string())
    }
}

/// Picks the bundled sheet built for `version`. Tile indices are positional
/// and renumbered between NetHack lines, so this pairing is not cosmetic.
fn sheet_for_version(tilesets: &HashMap<String, Tileset>, version: NetHackVersion) -> String {
    tilesets
        .values()
        .map(|t| t.manifest())
        .find(|m| m.version == version)
        .or_else(|| tilesets.values().map(|t| t.manifest()).next())
        .map(|m| m.id.clone())
        .unwrap_or_default()
}

/// Starts the NetHack installed on this machine.
///
/// An empty `command` means "whatever is installed now", resolved at connect
/// time rather than stored, so the profile does not go stale when NetHack is
/// upgraded, moved, or installed after the profile was written.
fn start_local(
    profile: &Profile,
    cols: u32,
    rows: u32,
    events: mpsc::UnboundedSender<SessionEvent>,
) -> Result<Session, String> {
    let command = if profile.command.is_empty() {
        local::find().ok_or_else(|| local::LocalError::NotFound.to_string())?
    } else {
        profile.command.clone().into()
    };

    let mut config = LocalConfig::new(command);
    config.cols = cols as u16;
    config.rows = rows as u16;
    local::spawn(config, events).map_err(|e| e.to_string())
}

/// What to call a local game in the status bar.
fn describe_local(profile: &Profile) -> String {
    if profile.command.is_empty() {
        "NetHack on this computer".into()
    } else {
        profile.command.clone()
    }
}

/// Owns the demuxer and auto-login machine for one session's lifetime.
async fn consume_session(
    ui: UiSender,
    mut events: mpsc::UnboundedReceiver<SessionEvent>,
    session: Session,
    mut autologin: Option<AutoLogin>,
    version: NetHackVersion,
    tile_count: u32,
    slot: SessionSlot,
) {
    let status = |s| ui(UiEvent::Status(s));
    let mut demuxer = Demuxer::new();
    let mut announced_tiledata = false;
    // The profile only records which release the player expects. One host can
    // serve several, so take the server's own word for it. See banner.rs.
    let mut version_watch = VersionWatch::new();

    // Diagnostics, off unless the environment asks for them. See debuglog.rs.
    let mut debug = file_from_env("NHTILES_LOG").map(|f| TileDebugLog::new(f, tile_count));
    let mut raw = file_from_env("NHTILES_RAW");

    while let Some(event) = events.recv().await {
        match event {
            SessionEvent::Data(bytes) => {
                if let Some(raw) = raw.as_mut() {
                    use std::io::Write;
                    let _ = raw.write_all(&bytes);
                    let _ = raw.flush();
                }

                if version_watch.wants_output() {
                    let text: String = bytes.iter().map(|&b| b as char).collect();
                    if let Some(found) = version_watch.observe(&text) {
                        let warning = version_warning(&found, version);
                        if let Some(warning) = warning.as_deref() {
                            log::warn!("{warning}");
                        }
                        ui(UiEvent::ServerVersion {
                            text: found.text,
                            version: found.version,
                            warning,
                        });
                    }
                }

                if let Some(login) = autologin.as_mut() {
                    // Only the plain text matters here, and only until the
                    // credentials are in.
                    let text: String = bytes.iter().map(|&b| b as char).collect();
                    if let Some(reply) = login.observe(&text) {
                        let _ = session.write(reply);
                    }
                    // Say which login this is about: the status bar has
                    // already reported the *SSH* connection, and the two are
                    // different accounts entirely.
                    let outcome = match login.state() {
                        AutoLoginState::Failed(reason) => Some(Status::Error(reason.clone())),
                        AutoLoginState::LoggedIn => Some(Status::Info(format!(
                            "Logged in to the game server as {}",
                            login.username()
                        ))),
                        _ => None,
                    };
                    if let Some(outcome) = outcome {
                        status(outcome);
                        autologin = None;
                    } else if !login.wants_output() {
                        autologin = None;
                    }
                }

                let decoded = demuxer.feed(&bytes);
                if let Some(debug) = debug.as_mut() {
                    debug.observe(&decoded);
                }
                if !decoded.is_empty() {
                    let items = decoded
                        .into_iter()
                        .map(|item| {
                            let flags = match &item {
                                StreamItem::Event {
                                    event: TileEvent::GlyphStart { flags, .. },
                                } => Some(GlyphFlags::decode(*flags, version)),
                                _ => None,
                            };
                            (item, flags)
                        })
                        .collect();
                    ui(UiEvent::Stream(items));
                }
                if !announced_tiledata && demuxer.saw_tile_data() {
                    announced_tiledata = true;
                    ui(UiEvent::TiledataSeen);
                }
            }
            SessionEvent::Status(message) => status(Status::Info(message)),
            SessionEvent::Closed { reason } => {
                status(Status::Closed(reason));
                break;
            }
        }
    }

    if let Some(debug) = debug.as_mut() {
        debug.summarize();
    }
    let mut slot = slot.lock().unwrap();
    if slot.as_ref().is_some_and(|s| s.same_as(&session)) {
        *slot = None;
    }
}

/// The warning to show when the server is not the release the profile expects.
///
/// One host can serve several releases: Hardfought's menu offers 3.4.3, 3.6.7
/// and 5.0.1 behind a single SSH host. The profile holds a guess, and the
/// startup banner holds the truth. Returns `None` when they agree.
fn version_warning(found: &ServerVersion, profile: NetHackVersion) -> Option<String> {
    if found.version == Some(profile) {
        return None;
    }
    let expected = version_name(profile);
    Some(match found.version {
        Some(actual) => format!(
            "This server runs NetHack {}, but this profile is set to {expected}. \
             Tiles will be wrong. Disconnect, then set the profile's NetHack \
             version to {}.",
            found.text,
            version_name(actual)
        ),
        // Naming the release is the useful half even with no sheet to offer.
        // It says why the tiles look wrong, which stops the player looking for
        // a setting that would put them right.
        None => format!(
            "This server runs NetHack {}, which this app has no tile sheet for. \
             Tiles will be wrong. Turn tiles off, or start a {expected} game on \
             this server.",
            found.text
        ),
    })
}

fn version_name(version: NetHackVersion) -> &'static str {
    match version {
        NetHackVersion::V36 => "NetHack 3.6",
        NetHackVersion::V50 => "NetHack 5.0 / 3.7",
    }
}

/// Decides whether to answer the dgamelaunch login prompt for a profile.
///
/// A saved password is never held back: a player who typed one in wants it
/// used, and the alternative is watching the app stop at a prompt it could
/// have answered. Both halves have to be known, because the name is typed
/// first and a password sent in its place appears on screen in clear text.
fn autologin_for(profile: &Profile, password: Option<String>) -> Option<AutoLogin> {
    // A local game is already "logged in" as whoever is at the keyboard.
    if profile.transport == Transport::Local || profile.game_user.is_empty() {
        return None;
    }
    Some(AutoLogin::new(profile.game_user.clone(), password?))
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;

    fn server(game_user: &str) -> Profile {
        Profile {
            host: "nethack.alt.org".into(),
            ssh_user: "nethack".into(),
            game_user: game_user.into(),
            ..Profile::new("nao", "NAO")
        }
    }

    #[test]
    fn a_saved_login_is_typed_at_the_prompt() {
        let login = autologin_for(&server("username"), Some("hunter2".into()));
        assert!(login.is_some());
    }

    #[test]
    fn a_local_game_has_no_prompt_to_answer() {
        let mut profile = server("username");
        profile.transport = Transport::Local;
        assert!(autologin_for(&profile, Some("hunter2".into())).is_none());
    }

    #[test]
    fn without_a_saved_password_the_player_types_it() {
        assert!(autologin_for(&server("username"), None).is_none());
    }

    fn found(text: &str, version: Option<NetHackVersion>) -> ServerVersion {
        ServerVersion {
            text: text.into(),
            version,
        }
    }

    #[test]
    fn a_server_running_the_release_the_profile_expects_says_nothing() {
        let warning = version_warning(
            &found("3.6.7", Some(NetHackVersion::V36)),
            NetHackVersion::V36,
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn a_5_0_server_under_a_3_6_profile_is_reported() {
        // The case this exists for: Hardfought serves 3.6.7 and 5.0.0 from one
        // host, and the wrong pairing draws a statue of a thug for every
        // unexplored square.
        let warning = version_warning(
            &found("5.0.0-0", Some(NetHackVersion::V50)),
            NetHackVersion::V36,
        )
        .expect("a mismatch must be reported");
        assert!(warning.contains("5.0.0-0"), "{warning}");
        assert!(warning.contains("3.6"), "{warning}");
    }

    #[test]
    fn the_warning_says_which_setting_to_change() {
        // A warning with no next step just tells the player something is
        // broken.
        let warning = version_warning(
            &found("5.0.0-0", Some(NetHackVersion::V50)),
            NetHackVersion::V36,
        )
        .expect("a mismatch must be reported");
        assert!(warning.contains("version"), "{warning}");
    }

    #[test]
    fn a_release_with_no_sheet_is_named_rather_than_guessed_at() {
        let warning = version_warning(&found("3.4.3", None), NetHackVersion::V36)
            .expect("an unsupported release must be reported");
        assert!(warning.contains("3.4.3"), "{warning}");
        // It must not claim a sheet would fix it, because none would.
        assert!(!warning.contains("5.0"), "{warning}");
    }

    #[test]
    fn a_password_without_a_username_answers_nothing() {
        // Sending a password to the menu that asks for a name would type the
        // secret where the screen shows it.
        assert!(autologin_for(&server(""), Some("hunter2".into())).is_none());
    }

    /// Collects what the controller sends, as a UI would.
    fn recorder() -> (UiSender, Arc<Mutex<Vec<UiEvent>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        (Arc::new(move |e| sink.lock().unwrap().push(e)), seen)
    }

    /// The banner line as Hardfought prints it. See banner.rs.
    const BANNER: &[u8] =
        b"\x1b[7;1H         Version 5.0.0-0 Unix post-release, built Jul 10 2026 22:34:55.\r";
    /// An unexplored cell on 5.0: tile 1469, flag `MG_UNEXPL`.
    const UNEXPLORED: &[u8] = b"\x1b[1;0;1469;2048z \x1b[1;1z";

    fn new_session() -> (Session, mpsc::UnboundedReceiver<crate::session::Command>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Session::new(tx), rx)
    }

    async fn run(events: Vec<SessionEvent>, slot: SessionSlot, session: Session) -> Vec<UiEvent> {
        let (ui, seen) = recorder();
        let (tx, rx) = mpsc::unbounded_channel();
        for event in events {
            tx.send(event).unwrap();
        }
        consume_session(ui, rx, session, None, NetHackVersion::V50, 0, slot).await;
        let seen = seen.lock().unwrap().clone();
        seen
    }

    #[tokio::test]
    async fn a_session_is_reported_to_the_ui_in_order() {
        let (session, _commands) = new_session();
        let slot: SessionSlot = Arc::new(Mutex::new(Some(session.clone())));
        let seen = run(
            vec![
                SessionEvent::Data(BANNER.to_vec()),
                SessionEvent::Data(UNEXPLORED.to_vec()),
                SessionEvent::Data(UNEXPLORED.to_vec()),
                SessionEvent::Data(BANNER.to_vec()),
                SessionEvent::Status("Host key accepted".into()),
                SessionEvent::Closed { reason: None },
            ],
            slot.clone(),
            session,
        )
        .await;

        let count = |f: fn(&UiEvent) -> bool| seen.iter().filter(|e| f(e)).count();
        assert_eq!(count(|e| matches!(e, UiEvent::TiledataSeen)), 1, "{seen:?}");
        assert_eq!(
            count(|e| matches!(e, UiEvent::ServerVersion { .. })),
            1,
            "{seen:?}"
        );
        assert!(seen.contains(&UiEvent::ServerVersion {
            text: "5.0.0-0".into(),
            version: Some(NetHackVersion::V50),
            warning: None,
        }));

        // The flags arrive decoded for the version, so the overlay can skip
        // the black square that hides a cell nobody has seen.
        let glyph = seen.iter().find_map(|e| match e {
            UiEvent::Stream(items) => items.iter().find_map(|(item, flags)| match item {
                StreamItem::Event {
                    event: TileEvent::GlyphStart { tile, .. },
                } => Some((*tile, *flags)),
                _ => None,
            }),
            _ => None,
        });
        let (tile, flags) = glyph.expect("a glyph must reach the UI");
        assert_eq!(tile, 1469);
        assert!(flags.expect("glyph flags are decoded").unexplored);

        assert!(seen.contains(&UiEvent::Status(Status::Info("Host key accepted".into()))));
        assert_eq!(seen.last(), Some(&UiEvent::Status(Status::Closed(None))));
        assert!(
            slot.lock().unwrap().is_none(),
            "a closed session frees the slot"
        );
    }

    #[tokio::test]
    async fn text_items_carry_no_flags() {
        let (session, _commands) = new_session();
        let seen = run(
            vec![
                SessionEvent::Data(b"hello".to_vec()),
                SessionEvent::Closed { reason: None },
            ],
            Arc::new(Mutex::new(None)),
            session,
        )
        .await;
        let UiEvent::Stream(items) = &seen[0] else {
            panic!("expected a stream batch first, got {seen:?}");
        };
        assert_eq!(items[0].1, None);
    }

    #[tokio::test]
    async fn an_old_session_that_ends_late_leaves_the_new_one_alone() {
        // Disconnect, connect again, and then the first session's reader
        // finishes. It must not throw away the session the player now has.
        let (old, _old_commands) = new_session();
        let (new, _new_commands) = new_session();
        let slot: SessionSlot = Arc::new(Mutex::new(Some(new.clone())));
        run(
            vec![SessionEvent::Closed { reason: None }],
            slot.clone(),
            old,
        )
        .await;
        assert!(slot
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| s.same_as(&new)));
    }

    /// A scoped profile file, so tests stay off the real config and keychain.
    struct TempStore(std::path::PathBuf);

    impl TempStore {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nethack-tiles-controller-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            TempStore(dir)
        }

        fn load(&self) -> ProfileStore {
            let secrets = crate::profiles::MemorySecrets::default();
            ProfileStore::load(self.0.join("profiles.toml"), Box::new(secrets)).unwrap()
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn connect_while_connected_is_refused() {
        let temp = TempStore::new("connected");
        let (ui, seen) = recorder();
        let controller = Controller::with_store(Handle::current(), ui, temp.load()).unwrap();
        controller.save_profile(server("username"), None).unwrap();
        let (session, _commands) = new_session();
        *controller.session.lock().unwrap() = Some(session);

        let err = controller
            .connect("nao", 80, 24)
            .expect_err("a second session must be refused");
        assert!(err.contains("already connected"), "{err}");
        assert!(seen.lock().unwrap().is_empty(), "nothing starts");
    }

    #[tokio::test]
    async fn connect_to_an_unknown_profile_is_refused() {
        let temp = TempStore::new("unknown");
        let (ui, _seen) = recorder();
        let controller = Controller::with_store(Handle::current(), ui, temp.load()).unwrap();
        assert!(controller.connect("nope", 80, 24).is_err());
    }

    #[tokio::test]
    async fn the_bundled_sheets_are_listed_by_name() {
        let temp = TempStore::new("sheets");
        let (ui, _seen) = recorder();
        let controller = Controller::with_store(Handle::current(), ui, temp.load()).unwrap();
        let names: Vec<_> = controller.tilesets().into_iter().map(|m| m.name).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert_eq!(names.len(), 2);
    }

    /// Saved profiles hold the id of the sheet, so new art must not change it.
    #[test]
    fn the_5_0_sheet_is_named_5_0_1_and_keeps_its_id() {
        let sheets = bundled_tilesets().unwrap();
        let sheet = sheets.get("vanilla-5.0.0-16").expect("saved profiles name this id");
        assert_eq!(sheet.manifest().name, "Vanilla 16x16 (NetHack 5.0.1)");
    }
}
