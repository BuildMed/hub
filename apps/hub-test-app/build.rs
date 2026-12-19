//! Links the VC runtime statically and the Universal CRT dynamically on MSVC, as the launcher does through
//! `tauri-build`. Windows always has the Universal CRT, but not `vcruntime140.dll`, so without this the app
//! wouldn't start on a clean Windows PC. The link arguments apply to the app and its tests alike.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    static_vcruntime::metabuild();
}
