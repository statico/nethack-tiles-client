//! Turns key presses into the bytes a terminal sends.
//!
//! NetHack's meta commands (`M-l` loot, `M-f` force, `M-p` pray, ...) are the
//! ASCII code with the eighth bit set: `cmd.c` looks them up as `M(c)`, which
//! is `0x80 | c`. A terminal with a real meta key sends exactly that single
//! byte, and `tty_nhgetch` reads it unchanged, so no server-side option is
//! involved.
//!
//! Two things stop a usual terminal from doing this on macOS:
//!
//! - By default Option composes characters -- Option+l is "¬" -- so nothing
//!   resembling a command reaches the server.
//! - The common "Option is Meta" setting sends `ESC` followed by the key
//!   instead of the high-bit byte. NetHack only reads that as a meta command
//!   when the player has `OPTIONS=altmeta` in their `.nethackrc` on the
//!   server, which this client cannot set for them. Without it, `ESC l`
//!   cancels and then walks east.
//!
//! So the chord is caught and the meta byte written directly. The *physical*
//! key is what matters, not the character the OS composed from it.
//!
//! Key codes use the names of the web `KeyboardEvent.code` values (`KeyL`,
//! `Digit2`, `ArrowLeft`), because those name physical keys independent of the
//! layout and the UI toolkit.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub alt: bool,
    pub ctrl: bool,
    /// Command on macOS, the Windows key elsewhere.
    pub meta: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput<'a> {
    /// Physical key, e.g. `KeyL` or `Digit2`.
    pub code: &'a str,
    /// The text the OS made from the key, if any.
    pub text: Option<&'a str>,
    pub mods: Mods,
}

/// The byte to send for a meta chord, or `None` when the key is no meta chord.
pub fn meta_byte(key: &KeyInput) -> Option<u8> {
    let m = key.mods;
    // Command belongs to macOS; Control has its own encoding, and NetHack has
    // no meta-control commands.
    if !m.alt || m.ctrl || m.meta {
        return None;
    }
    if let Some(letter) = letter(key.code) {
        let ch = if m.shift {
            letter
        } else {
            letter.to_ascii_lowercase()
        };
        return Some(0x80 | ch);
    }
    // Anything else -- arrows, function keys, punctuation whose position
    // varies by layout -- has no meta command, so leave it alone.
    digit(key.code).map(|d| 0x80 | d)
}

/// The capital for `KeyA`..`KeyZ`.
fn letter(code: &str) -> Option<u8> {
    match code.strip_prefix("Key")?.as_bytes() {
        &[c] if c.is_ascii_uppercase() => Some(c),
        _ => None,
    }
}

/// The ASCII digit for `Digit0`..`Digit9`.
fn digit(code: &str) -> Option<u8> {
    match code.strip_prefix("Digit")?.as_bytes() {
        &[c] if c.is_ascii_digit() => Some(c),
        _ => None,
    }
}

/// True for Ctrl+R, NetHack's "redraw the screen" command.
///
/// Pressed anywhere in the game window (the display panel, say), it is still
/// meant for the game.
pub fn is_redraw_chord(key: &KeyInput) -> bool {
    let m = key.mods;
    key.code == "KeyR" && m.ctrl && !m.alt && !m.meta && !m.shift
}

/// The bytes a terminal sends for a key press. Empty when the key sends
/// nothing.
///
/// `app_cursor` is DECCKM, the mode in which the cursor keys send `ESC O`
/// instead of `ESC [`. Programs that turn it on expect the other form.
// ponytail: no xterm modifier parameters (`ESC[1;5A` for Ctrl+Up) and no
// application keypad mode; NetHack reads neither. Add them if a game needs them.
pub fn encode_key(key: &KeyInput, app_cursor: bool) -> Vec<u8> {
    if let Some(byte) = meta_byte(key) {
        return vec![byte];
    }
    let m = key.mods;
    // Command chords are for the OS and the app, never the game.
    if m.meta {
        return Vec::new();
    }
    if m.ctrl && !m.alt {
        if let Some(letter) = letter(key.code) {
            return vec![letter & 0x1f];
        }
    }

    let cursor = |c: u8| {
        let intro = if app_cursor { b'O' } else { b'[' };
        vec![0x1b, intro, c]
    };
    let tilde = |n: &str| format!("\x1b[{n}~").into_bytes();
    match key.code {
        "Enter" | "NumpadEnter" => b"\r".to_vec(),
        "Backspace" => vec![0x7f],
        "Tab" if m.shift => b"\x1b[Z".to_vec(),
        "Tab" => b"\t".to_vec(),
        "Escape" => vec![0x1b],
        "ArrowUp" => cursor(b'A'),
        "ArrowDown" => cursor(b'B'),
        "ArrowRight" => cursor(b'C'),
        "ArrowLeft" => cursor(b'D'),
        "Home" => cursor(b'H'),
        "End" => cursor(b'F'),
        "Insert" => tilde("2"),
        "Delete" => tilde("3"),
        "PageUp" => tilde("5"),
        "PageDown" => tilde("6"),
        "F1" => b"\x1bOP".to_vec(),
        "F2" => b"\x1bOQ".to_vec(),
        "F3" => b"\x1bOR".to_vec(),
        "F4" => b"\x1bOS".to_vec(),
        "F5" => tilde("15"),
        "F6" => tilde("17"),
        "F7" => tilde("18"),
        "F8" => tilde("19"),
        "F9" => tilde("20"),
        "F10" => tilde("21"),
        "F11" => tilde("23"),
        "F12" => tilde("24"),
        _ => key.text.map(|t| t.as_bytes().to_vec()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key press with Option held unless overridden.
    fn press(code: &str) -> KeyInput<'_> {
        KeyInput {
            code,
            text: Some("¬"),
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        }
    }

    fn with(mut key: KeyInput<'_>, f: impl FnOnce(&mut Mods)) -> KeyInput<'_> {
        f(&mut key.mods);
        key
    }

    #[test]
    fn turns_option_l_into_the_byte_nethack_reads_as_m_l() {
        assert_eq!(meta_byte(&press("KeyL")), Some(0xec));
    }

    #[test]
    fn reads_the_physical_key_rather_than_the_character_macos_composes() {
        // Option+n produces "˜" on a US layout. Going by the text would send
        // a tilde and NetHack would see no command at all.
        let key = KeyInput {
            text: Some("˜"),
            ..press("KeyN")
        };
        assert_eq!(meta_byte(&key), Some(0x80 | 0x6e));
    }

    #[test]
    fn sends_the_capital_when_shift_is_held() {
        assert_eq!(
            meta_byte(&with(press("KeyN"), |m| m.shift = true)),
            Some(0x80 | 0x4e)
        );
    }

    #[test]
    fn handles_digits() {
        assert_eq!(meta_byte(&press("Digit2")), Some(0x80 | 0x32));
    }

    #[test]
    fn ignores_a_key_pressed_without_option() {
        assert_eq!(meta_byte(&with(press("KeyL"), |m| m.alt = false)), None);
    }

    #[test]
    fn ignores_command_chords_which_belong_to_the_os() {
        assert_eq!(meta_byte(&with(press("KeyL"), |m| m.meta = true)), None);
    }

    #[test]
    fn ignores_control_chords_which_have_their_own_encoding() {
        assert_eq!(meta_byte(&with(press("KeyL"), |m| m.ctrl = true)), None);
    }

    #[test]
    fn ignores_keys_with_no_meta_form() {
        assert_eq!(meta_byte(&press("ArrowLeft")), None);
        assert_eq!(meta_byte(&press("F5")), None);
    }

    /// A plain R with no modifiers.
    fn r() -> KeyInput<'static> {
        KeyInput {
            code: "KeyR",
            text: Some("r"),
            mods: Mods::default(),
        }
    }

    #[test]
    fn redraw_is_ctrl_r() {
        assert!(is_redraw_chord(&with(r(), |m| m.ctrl = true)));
    }

    #[test]
    fn redraw_is_not_command_r_or_ctrl_shift_r() {
        assert!(!is_redraw_chord(&with(r(), |m| m.meta = true)));
        assert!(!is_redraw_chord(&with(r(), |m| {
            m.ctrl = true;
            m.shift = true;
        })));
    }

    #[test]
    fn redraw_is_not_f5() {
        let f5 = KeyInput {
            code: "F5",
            text: None,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        assert!(!is_redraw_chord(&f5));
    }

    fn key<'a>(code: &'a str, text: Option<&'a str>) -> KeyInput<'a> {
        KeyInput {
            code,
            text,
            mods: Mods::default(),
        }
    }

    #[test]
    fn sends_printable_text_as_utf8() {
        assert_eq!(encode_key(&key("KeyA", Some("a")), false), b"a");
        assert_eq!(encode_key(&key("KeyE", Some("é")), false), "é".as_bytes());
    }

    #[test]
    fn sends_carriage_return_for_enter() {
        assert_eq!(encode_key(&key("Enter", Some("\r")), false), b"\r");
        assert_eq!(encode_key(&key("NumpadEnter", None), false), b"\r");
    }

    #[test]
    fn sends_delete_for_backspace() {
        assert_eq!(encode_key(&key("Backspace", None), false), [0x7f]);
    }

    #[test]
    fn sends_tab_escape_and_back_tab() {
        assert_eq!(encode_key(&key("Tab", None), false), b"\t");
        assert_eq!(encode_key(&key("Escape", None), false), [0x1b]);
        let back = with(key("Tab", None), |m| m.shift = true);
        assert_eq!(encode_key(&back, false), b"\x1b[Z");
    }

    #[test]
    fn sends_control_codes_for_ctrl_letters() {
        // NetHack binds ^D kick, ^T teleport, ^X attributes, ^P previous
        // message, among others.
        let ctrl = |code| with(key(code, None), |m| m.ctrl = true);
        assert_eq!(encode_key(&ctrl("KeyA"), false), [0x01]);
        assert_eq!(encode_key(&ctrl("KeyD"), false), [0x04]);
        assert_eq!(encode_key(&ctrl("KeyZ"), false), [0x1a]);
        // Shift does not change the code, as on any terminal.
        let shifted = with(ctrl("KeyT"), |m| m.shift = true);
        assert_eq!(encode_key(&shifted, false), [0x14]);
    }

    #[test]
    fn sends_csi_arrows_in_normal_cursor_mode() {
        assert_eq!(encode_key(&key("ArrowUp", None), false), b"\x1b[A");
        assert_eq!(encode_key(&key("ArrowDown", None), false), b"\x1b[B");
        assert_eq!(encode_key(&key("ArrowRight", None), false), b"\x1b[C");
        assert_eq!(encode_key(&key("ArrowLeft", None), false), b"\x1b[D");
    }

    #[test]
    fn sends_ss3_arrows_in_application_cursor_mode() {
        assert_eq!(encode_key(&key("ArrowUp", None), true), b"\x1bOA");
        assert_eq!(encode_key(&key("ArrowLeft", None), true), b"\x1bOD");
        assert_eq!(encode_key(&key("Home", None), true), b"\x1bOH");
        assert_eq!(encode_key(&key("End", None), false), b"\x1b[F");
    }

    #[test]
    fn sends_vt_sequences_for_editing_and_function_keys() {
        assert_eq!(encode_key(&key("PageUp", None), false), b"\x1b[5~");
        assert_eq!(encode_key(&key("Delete", None), false), b"\x1b[3~");
        assert_eq!(encode_key(&key("F1", None), false), b"\x1bOP");
        assert_eq!(encode_key(&key("F5", None), false), b"\x1b[15~");
        assert_eq!(encode_key(&key("F12", None), false), b"\x1b[24~");
    }

    #[test]
    fn sends_the_meta_byte_and_not_the_composed_text_for_option_chords() {
        assert_eq!(encode_key(&press("KeyL"), false), [0xec]);
    }

    #[test]
    fn sends_nothing_for_command_chords() {
        let cmd = with(key("KeyQ", Some("q")), |m| m.meta = true);
        assert!(encode_key(&cmd, false).is_empty());
    }

    #[test]
    fn sends_nothing_for_a_bare_modifier() {
        assert!(encode_key(&key("ShiftLeft", None), false).is_empty());
    }
}
