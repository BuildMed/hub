fn main() {
    // App commands are declared here (ADR 0001), so no window can reach
    // them unless a capability allows it: the tester key commands (#14,
    // `src/tester_key.rs`), the product commands (#18, `src/commands.rs`),
    // the Settings commands (#36, the same file), sign-in (#87), licences
    // (#88, `src/licences.rs`) and the UI's panic report (#139, `src/crash_reports.rs`).
    //
    // The Windows manifest asks for `asInvoker` (ADR 0004, "The hub runs
    // unelevated"); `src/manifest.rs` tests what ends up in the exe.
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    let commands = tauri_build::AppManifest::new().commands(&[
        "sign_in_status",
        "sign_in",
        "sign_in_cancel",
        "sign_out",
        "account_email",
        "account_site_open",
        "licences_get",
        "licences_refresh",
        "licence_redeem",
        "tester_key_status",
        "tester_key_set",
        "tester_key_remove",
        "library_products",
        "install_offer",
        "install_start",
        "install_pause",
        "install_cancel",
        "product_play",
        "product_play_cancel",
        "product_auto_update",
        "product_repair",
        "product_uninstall",
        "library_folders",
        "library_add",
        "library_set_default",
        "library_open",
        "settings_get",
        "downloads_set",
        "startup_set",
        "ui_panicked",
    ]);
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .windows_attributes(windows)
            .app_manifest(commands),
    )
    .expect("tauri-build failed");
}
