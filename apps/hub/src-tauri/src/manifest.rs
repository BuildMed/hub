//! The hub's Windows application manifest (ADR 0004, "The hub runs
//! unelevated"). `build.rs` embeds `windows-app-manifest.xml`, which asks for
//! `asInvoker`: Windows never offers to elevate the hub, and never guesses it
//! needs elevation from its name. Tauri's default manifest has no
//! `requestedExecutionLevel` at all.

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::System::LibraryLoader::{
        FindResourceW, LoadResource, LockResource, SizeofResource,
    };

    /// `RT_MANIFEST`, and the ID Windows reads an exe's manifest from.
    const RT_MANIFEST: usize = 24;
    const CREATEPROCESS_MANIFEST_RESOURCE_ID: usize = 1;

    /// Reads the manifest embedded in this exe. tauri-build links its
    /// resources into every binary of the crate, so the test binary carries
    /// the same manifest as `BuildMed Hub.exe`.
    fn embedded_manifest() -> String {
        // SAFETY: a null module is this exe. The resource IDs are integer
        // resources (MAKEINTRESOURCE). The resource's memory lives as long as
        // the module, and `size` bytes of it are readable.
        unsafe {
            let resource = FindResourceW(
                std::ptr::null_mut(),
                CREATEPROCESS_MANIFEST_RESOURCE_ID as *const u16,
                RT_MANIFEST as *const u16,
            );
            assert!(!resource.is_null(), "no RT_MANIFEST resource 1");
            let size = SizeofResource(std::ptr::null_mut(), resource) as usize;
            let data = LockResource(LoadResource(std::ptr::null_mut(), resource));
            assert!(!data.is_null() && size > 0, "empty manifest resource");
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size);
            String::from_utf8_lossy(bytes).into_owned()
        }
    }

    /// The manifest without its XML comments, which Windows ignores: a
    /// commented-out `requestedExecutionLevel` must not pass.
    fn without_comments(manifest: &str) -> String {
        let mut rest = manifest;
        let mut kept = String::new();
        while let Some(start) = rest.find("<!--") {
            kept.push_str(&rest[..start]);
            rest = rest[start..]
                .find("-->")
                .map_or("", |end| &rest[start + end + 3..]);
        }
        kept.push_str(rest);
        kept
    }

    #[test]
    fn comments_are_ignored() {
        let commented =
            r#"<a><!-- <requestedExecutionLevel level="asInvoker" uiAccess="false" /> --></a>"#;
        assert!(!without_comments(commented).contains("requestedExecutionLevel"));
        assert_eq!(without_comments("a<!-- x -->b<!-- y"), "ab");
    }

    #[test]
    fn the_exe_asks_to_run_as_invoker() {
        let manifest = without_comments(&embedded_manifest());
        let level = manifest
            .split("<requestedExecutionLevel")
            .nth(1)
            .and_then(|rest| rest.split("/>").next())
            .unwrap_or_else(|| panic!("no requestedExecutionLevel in:\n{manifest}"));
        assert!(level.contains(r#"level="asInvoker""#), "{level}");
        assert!(level.contains(r#"uiAccess="false""#), "{level}");
        assert_eq!(manifest.matches("<requestedExecutionLevel").count(), 1);
    }

    /// Tauri's dialogs need Common Controls v6, which the default manifest
    /// declared; replacing it must keep that dependency.
    #[test]
    fn the_manifest_keeps_common_controls_v6() {
        let manifest = without_comments(&embedded_manifest());
        assert!(manifest.contains("Microsoft.Windows.Common-Controls"));
        assert!(manifest.contains(r#"version="6.0.0.0""#));
    }
}
