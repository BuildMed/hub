//! On MSVC: links the VC runtime statically and the Universal CRT dynamically, as the launcher does through
//! `tauri-build`, and embeds `app.manifest` in the executable.
//!
//! Windows always has the Universal CRT, but not `vcruntime140.dll`, so without the static VC runtime the app
//! wouldn't start on a clean Windows PC. Those link arguments apply to the app and its tests alike.
//!
//! The manifest makes the app per-monitor DPI aware, so its message box is sharp on high-DPI screens. MSVC's linker
//! embeds it (`/MANIFEST:EMBED`), so no resource compiler or extra crate is needed, and the same input gives the same
//! manifest resource on every build. `rustc-link-arg-bins` gives it to the app's executable and to the unit-test
//! build of `main.rs` (harmless there), not to the integration tests or the launcher. `/Brepro` keeps
//! timestamps out of the executable, so a rebuild of the same source in the same folder gives the same bytes.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    static_vcruntime::metabuild();
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if msvc {
        let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("app.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest.display()
        );
        // Without this, link.exe would also add its own `requestedExecutionLevel` next to the manifest's.
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
        // No timestamps in the executable, so the same source builds the same bytes.
        println!("cargo:rustc-link-arg-bins=/Brepro");
    }
}
