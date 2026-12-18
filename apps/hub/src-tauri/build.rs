fn main() {
    // App commands, once there are any, are declared here with
    // `tauri_build::Attributes::app_manifest` (ADR 0001), so no window can
    // reach them unless a capability allows it.
    tauri_build::build();
}
