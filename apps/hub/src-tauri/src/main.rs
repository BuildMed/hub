//! BuildMed Hub: the Tauri shell around the Leptos UI and the engine.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod elevation;
mod manifest;

fn main() {
    // ADR 0004's elevation check: the hub runs with the player's normal
    // rights; an elevated start is refused, except on PCs where every app
    // runs as administrator (UAC off), where it warns once and carries on.
    if !elevation::may_start() {
        std::process::exit(1);
    }

    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("BuildMed Hub failed to start");
}
