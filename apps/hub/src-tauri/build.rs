fn main() {
    // App commands, once there are any, are declared here with
    // `tauri_build::Attributes::app_manifest` (ADR 0001), so no window can
    // reach them unless a capability allows it.
    //
    // The Windows manifest asks for `asInvoker` (ADR 0004, "The hub runs
    // unelevated"); `src/manifest.rs` tests what ends up in the exe.
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("tauri-build failed");
}
