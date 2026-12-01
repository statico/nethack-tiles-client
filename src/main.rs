// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;

fn main() {
    // A release build on Windows has no console, so a panic message on
    // stderr goes nowhere. Keep a copy in a file that a bug report can quote.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = std::env::temp_dir().join("nethack-tiles-client-panic.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{info}\n{}", std::backtrace::Backtrace::force_capture());
        }
        default_hook(info);
    }));
    nethack_tiles_lib::ui::app::run();
}
