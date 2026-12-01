//! Turns the byte stream from the server into text the terminal can show.
//!
//! A terminal emulator decodes its input as UTF-8 and drops or replaces any
//! byte that cannot be part of a valid sequence. NetHack's `IBMgraphics` symset
//! sends raw CP437 -- `0xCD` for a horizontal wall, `0xFA` for floor -- so on
//! that setting the whole map disappears: the bytes never reach a cell, and the
//! overlay, which reads cells back to decide what a glyph landed on, sees every
//! terrain square as blank.
//!
//! So decoding happens here instead. A byte that starts a valid UTF-8 sequence
//! is decoded as UTF-8, because plenty of servers do send it; anything else is
//! a CP437 byte and becomes the character that code page names. The two cannot
//! be confused: a real UTF-8 sequence is a lead byte followed by continuation
//! bytes, and CP437 map symbols are not.
//!
//! One byte in, one character out for the CP437 path. That matters beyond
//! looks: the overlay counts characters to work out how many cells a write
//! covered.
//!
//! A sequence is decoded only from the bytes it arrives with. Nothing is held
//! back for the next chunk, because the demuxer hands over a glyph's character
//! as an item of its own -- holding that byte would strand every wall on the
//! map until the next one happened along. The cost is that a UTF-8 character
//! split across two reads decodes as its CP437 bytes instead. That is rare, it
//! costs two odd characters rather than a blank map, and it cannot happen at
//! all on the symsets that send one byte per symbol.

/// CP437's upper half, `0x80` first. Its lower half is ASCII.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', //
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', //
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', //
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', //
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', //
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', //
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', //
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', ' ',
];

/// How many bytes follow a UTF-8 lead byte, or 0 if it is not one.
fn continuation_count(lead: u8) -> usize {
    match lead {
        0xc2..=0xdf => 1,
        0xe0..=0xef => 2,
        0xf0..=0xf4 => 3,
        // 0xc0 and 0xc1 would be overlong; 0x80..0xbf is a stray continuation.
        _ => 0,
    }
}

/// Decodes one chunk of server bytes into text for the terminal.
pub fn decode_stream(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }

        let need = continuation_count(b);
        let rest = bytes.get(i + 1..i + 1 + need).filter(|_| need > 0);
        // A lead byte and continuations can still name a surrogate or a value
        // past U+10FFFF, which no `char` can hold. Those fall to CP437 like any
        // other byte that is not real UTF-8.
        let decoded = rest
            .filter(|rest| rest.iter().all(|r| (0x80..=0xbf).contains(r)))
            .and_then(|rest| {
                let lead = u32::from(b & (0x7f >> need));
                let cp = rest
                    .iter()
                    .fold(lead, |cp, &r| (cp << 6) | u32::from(r & 0x3f));
                char::from_u32(cp)
            });
        match decoded {
            Some(c) => {
                out.push(c);
                i += need + 1;
            }
            None => {
                out.push(CP437_HIGH[usize::from(b - 0x80)]);
                i += 1;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::decode_stream;

    #[test]
    fn passes_ascii_through_unchanged() {
        assert_eq!(decode_stream(&[0x68, 0x69]), "hi");
    }

    #[test]
    fn leaves_escape_sequences_alone() {
        assert_eq!(decode_stream(&[0x1b, 0x5b, 0x31, 0x6d]), "\x1b[1m");
    }

    #[test]
    fn decodes_valid_utf8() {
        assert_eq!(decode_stream(&[0xc3, 0xba]), "ú");
    }

    #[test]
    fn decodes_a_three_byte_utf8_sequence() {
        assert_eq!(decode_stream(&[0xe2, 0x94, 0x80]), "─");
    }

    #[test]
    fn maps_ibmgraphics_bytes_through_cp437() {
        // The bytes seen on the wire from NAO. None is valid UTF-8, so a
        // terminal drops them without this and the map never reaches a cell.
        assert_eq!(decode_stream(&[0xcd]), "═");
        assert_eq!(decode_stream(&[0xce]), "╬");
        assert_eq!(decode_stream(&[0xfa]), "·");
        assert_eq!(decode_stream(&[0xf0]), "≡");
    }

    #[test]
    fn gives_one_character_per_byte_for_a_cp437_run() {
        // The count is what tells the overlay how many cells a write covered,
        // so a run of wall must not come out longer or shorter than it is.
        let s = decode_stream(&[0xcd, 0xcd, 0xcd]);
        assert_eq!(s, "═══");
        assert_eq!(s.chars().count(), 3);
    }

    #[test]
    fn treats_a_lead_byte_with_nothing_valid_after_it_as_cp437() {
        assert_eq!(decode_stream(&[0xcd, 0x41]), "═A");
    }

    #[test]
    fn treats_a_stray_continuation_byte_as_cp437() {
        assert_eq!(decode_stream(&[0xba]), "║");
    }

    #[test]
    fn decodes_a_mixed_line_of_walls_and_ascii() {
        // A wall run ending in the doorway NetHack drew at the top of the room.
        assert_eq!(decode_stream(&[0xcd, 0xcd, 0xce, 0xcd]), "══╬═");
    }
}
