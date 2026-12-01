// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// A stand-in until the native UI exists: it proves the controller starts
// without Tauri and lists the profiles.
fn main() -> Result<(), String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let ui = std::sync::Arc::new(|event| eprintln!("{event:?}"));
    let controller = nethack_tiles_lib::controller::Controller::new(runtime.handle().clone(), ui)?;
    for profile in controller.profiles() {
        println!("{}\t{}", profile.id, profile.name);
    }
    Ok(())
}
