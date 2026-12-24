//! Records what a dgamelaunch server sends while this tool presses keys.
//!
//! Tests that need real server output replay such a recording: CLAUDE.md
//! says to capture bytes, not to invent them. The tool does not log in. It
//! only presses the keys it is given, which is enough to watch a game.
//!
//! ```sh
//! cargo run --example capture -- us.hardfought.org out.raw w a
//! cargo run --example capture -- local:/path/to/nethack out.raw wait
//! ```
//!
//! A `local:` host runs that NetHack in a pseudo-terminal as `username`, so no
//! personal name gets into the recording. Set `NETHACKOPTIONS` to `@`
//! and the path of an options file. NetHack then reads that file and not the
//! player's own `.nethackrc`. If the variable holds options, it reads both.
//!
//! The tool sends one key argument every 3 seconds.
//! `\r`, `\n` and `\xNN` escapes work. The argument `wait` waits 15 s.
//! It prints the last screen.

use std::time::Duration;

use nethack_tiles_lib::local::{self, LocalConfig};
use nethack_tiles_lib::session::SessionEvent;
use nethack_tiles_lib::ssh::{self, SshConfig};
use nethack_tiles_lib::term::decode::decode_stream;
use nethack_tiles_lib::term::emulator::Emulator;
use tokio::sync::mpsc;

fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let (bytes, used): (Vec<u8>, usize) = match rest.as_bytes() {
            [b'\\', b'r', ..] => (vec![b'\r'], 2),
            [b'\\', b'n', ..] => (vec![b'\n'], 2),
            [b'\\', b'x', ..] if rest.len() >= 4 => match u8::from_str_radix(&rest[2..4], 16) {
                Ok(v) => (vec![v], 4),
                Err(_) => (vec![b'\\'], 1),
            },
            _ => (c.to_string().into_bytes(), c.len_utf8()),
        };
        out.extend(bytes);
        rest = &rest[used..];
    }
    out
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [host, out, keys @ ..] = args.as_slice() else {
        eprintln!("usage: capture HOST OUT.raw [KEY...]");
        std::process::exit(2);
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = match host.strip_prefix("local:") {
        Some(command) => {
            let mut config = LocalConfig::new(command);
            config.args = vec!["-u".into(), "username".into()];
            local::spawn(config, tx).expect("spawn")
        }
        None => ssh::connect(SshConfig::dgamelaunch(host, 22, "nethack"), tx).await.expect("connect"),
    };
    let mut raw = Vec::new();
    let mut emu = Emulator::new(80, 24);
    let mut keys = keys.iter();
    // A watched game never goes quiet, so keys go out on a fixed beat.
    let mut next = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        match tokio::time::timeout_at(next, rx.recv()).await {
            Ok(Some(SessionEvent::Data(bytes))) => {
                emu.write(&decode_stream(&bytes));
                raw.extend_from_slice(&bytes);
            }
            Ok(Some(SessionEvent::Status(m))) => eprintln!("[status] {m}"),
            Ok(Some(SessionEvent::Closed { reason })) => {
                eprintln!("[closed] {reason:?}");
                break;
            }
            Ok(None) => break,
            Err(_) => match keys.next() {
                Some(k) => {
                    next += Duration::from_secs(if k.starts_with("wait") { 15 } else { 3 });
                    if k.starts_with("wait") {
                        continue;
                    }
                    eprintln!("[send] {k}");
                    session.write(unescape(k)).expect("write");
                }
                None => break,
            },
        }
    }
    let _ = session.disconnect();
    std::fs::write(out, &raw).expect("write the capture");
    let (cols, rows) = emu.size();
    for r in 0..rows {
        let line: String = (0..cols).map(|c| emu.read_cell(c, r)).collect();
        println!("{}", line.trim_end());
    }
    eprintln!("{} bytes", raw.len());
}
