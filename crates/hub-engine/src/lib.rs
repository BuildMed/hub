//! BuildMed Hub engine.
//!
//! Downloads, verifies, installs, repairs, launches and uninstalls products
//! (ADR 0001). It holds no UI code, so a native shell could be added later.
//! Empty for now: the first engine work comes with the milestone 1 tickets.

/// The engine's crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
