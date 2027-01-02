//! BuildMed Hub: the Tauri shell around the Leptos UI and the engine.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod config;
mod crash_reports;
mod elevation;
mod headless;
mod library;
mod licences;
mod manifest;
#[path = "../../src/panic_place.rs"]
mod panic_place;
mod reports;
mod shell;
mod sign_in;
mod tester_key;
mod trust_store;

use std::sync::Arc;

use tauri::{Emitter, Manager};

fn main() {
    // ADR 0004: headless commands (`--remove-products`, etc.) are handled
    // before Tauri or any plugin starts, with their own elevation check and
    // exit code.
    if let Some(code) = headless::maybe_run() {
        std::process::exit(code);
    }

    // ADR 0004's elevation check: the hub runs with the player's normal
    // rights; an elevated start is refused, except on PCs where every app
    // runs as administrator (UAC off), where it warns once and carries on.
    if !elevation::may_start() {
        std::process::exit(1);
    }

    // Crash reports start only now: the headless commands and the elevation
    // check open no network connection (ADR 0004). A build without a DSN
    // starts nothing.
    let _reports = crash_reports::init();

    tauri::Builder::default()
        .manage(tester_key::KeyState::from_os())
        .setup(|app| {
            // The player's choices live in the per-user app folder
            // (`%LOCALAPPDATA%\org.buildmed.hub`).
            let settings = app
                .path()
                .app_local_data_dir()
                .ok()
                .map(|dir| dir.join("settings.json"));
            let handle = app.handle().clone();
            let keys =
                hub_engine::tester_key::os_store().map(hub_engine::tester_key::TesterKeys::new);
            let reports = reports::reports(app);
            let login = sign_in::login(app, reports.clone());
            let sender = reports
                .clone()
                .and_then(|reports| config::report_sender(&login, reports));
            let library = library::Library::new(
                config::Config::load(),
                keys,
                settings,
                Box::new(move |view| {
                    let _ = handle.emit(library::EVENT, view);
                }),
            )
            .with_issuer(config::pass_issuer(&login))
            .with_passes(config::download_passes(&login))
            .with_exited({
                let sender = sender.clone();
                Box::new(move || {
                    if let Some(sender) = &sender {
                        sender.look();
                    }
                })
            });
            let library = Arc::new(library);
            let handle = app.handle().clone();
            let licences = Arc::new(licences::Licences::new(
                config::licence_source(&login),
                library.licensed_products(),
                {
                    let library = Arc::clone(&library);
                    Box::new(move |list| {
                        library.set_licences(list);
                        let library = Arc::clone(&library);
                        tauri::async_runtime::spawn(async move { library.check_updates().await });
                    })
                },
                Box::new(move |view| {
                    let _ = handle.emit(licences::EVENT, view);
                }),
            ));
            tauri::async_runtime::spawn(Arc::clone(&library).keep_updated());
            app.manage(library);
            app.manage(Arc::clone(&licences));
            // A Start with Windows value from before `--minimized` gains it.
            if let Err(e) = shell::migrate_run_value() {
                eprintln!("BuildMed Hub: couldn't update the Start with Windows value: {e}");
            }
            // Started by Windows at sign-in (`Run` value): to the taskbar,
            // not the full window (#106).
            if std::env::args().any(|arg| arg == shell::MINIMIZED_ARG)
                && let Some(window) = app.get_webview_window("main")
            {
                let _ = window.minimize();
            }
            if let Some(sender) = sender {
                tauri::async_runtime::spawn(Arc::clone(&sender).run());
                app.manage(sender);
            }
            sign_in::setup(app, login, licences, reports);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                // WM_CLOSE and the title bar both come here. Keep the window
                // alive until writes finish, then ask Tauri to exit explicitly.
                api.prevent_close();
                let app = window.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    if app.state::<commands::Lib>().shutdown().await {
                        crash_reports::flush();
                        app.exit(0);
                    }
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            sign_in::sign_in_status,
            sign_in::sign_in,
            sign_in::sign_in_cancel,
            sign_in::sign_out,
            licences::account_email,
            licences::account_site_open,
            licences::licences_get,
            licences::licences_refresh,
            licences::licence_redeem,
            tester_key::tester_key_status,
            tester_key::tester_key_set,
            tester_key::tester_key_remove,
            commands::library_products,
            commands::install_offer,
            commands::install_start,
            commands::install_pause,
            commands::install_cancel,
            commands::product_play,
            commands::product_play_cancel,
            commands::product_auto_update,
            commands::product_repair,
            commands::product_uninstall,
            commands::library_folders,
            commands::library_add,
            commands::library_set_default,
            commands::library_open,
            commands::settings_get,
            commands::downloads_set,
            commands::startup_set,
            crash_reports::ui_panicked,
        ])
        .run(tauri::generate_context!())
        .expect("BuildMed Hub failed to start");
}
