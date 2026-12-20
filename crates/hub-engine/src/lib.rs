//! BuildMed Hub engine.
//!
//! Downloads, verifies, installs, repairs, launches and uninstalls products
//! (ADR 0001). It holds no UI code, so a native shell could be added later.

// Windows store unit tests reuse the integration tests' signed fixtures.
#[cfg(all(test, windows))]
extern crate self as hub_engine;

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
pub mod path;
pub mod record;
mod strict;
pub mod tester_key;
pub mod trust;

/// The engine's crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
