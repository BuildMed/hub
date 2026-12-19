//! BuildMed Hub: the Tauri shell around the Leptos UI and the engine.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod elevation;
mod manifest;
mod tester_key;

fn main() {
    // ADR 0004's elevation check: the hub runs with the player's normal
    // rights; an elevated start is refused, except on PCs where every app
    // runs as administrator (UAC off), where it warns once and carries on.
    if !elevation::may_start() {
        std::process::exit(1);
    }

    tauri::Builder::default()
        .manage(tester_key::KeyState::from_os())
        .invoke_handler(tauri::generate_handler![
            tester_key::tester_key_status,
            tester_key::tester_key_set,
            tester_key::tester_key_remove,
        ])
        .run(tauri::generate_context!())
        .expect("BuildMed Hub failed to start");
}
