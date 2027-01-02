//! BuildMed Hub engine.
//!
//! Downloads, verifies, installs, repairs, launches and uninstalls products
//! (ADR 0001). It holds no UI code, so a native shell could be added later.

// Windows store unit tests reuse the integration tests' signed fixtures.
#[cfg(all(test, windows))]
extern crate self as hub_engine;

#[cfg(windows)]
mod credentials;
pub mod descriptor;
pub mod digest;
pub mod download;
pub mod elevation;
pub mod error;
pub mod id;
#[cfg(any(unix, windows))]
pub mod install;
#[cfg(windows)]
pub mod known_folders;
#[cfg(any(unix, windows))]
pub mod launch;
#[cfg(not(target_family = "wasm"))]
pub mod licences;
#[cfg(not(target_family = "wasm"))]
mod net;
#[cfg(not(target_family = "wasm"))]
pub use net::{ReportClient, report_client};
pub mod path;
#[cfg(not(target_family = "wasm"))]
mod portal_api;
pub mod record;
#[cfg(any(unix, windows))]
pub mod repair;
#[cfg(any(unix, windows))]
pub mod reports;
#[cfg(not(target_family = "wasm"))]
pub mod sign_in;
mod strict;
pub mod tester_key;
pub mod trust;
#[cfg(any(unix, windows))]
pub mod uninstall;

/// The engine's crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
