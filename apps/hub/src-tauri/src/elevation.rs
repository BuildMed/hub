//! The startup elevation check (ADR 0004, "Common rules", `IsElevated`).
//!
//! The installer runs as administrator, but the hub downloads and runs
//! products, so it keeps the player's normal rights. It reads
//! `TokenIsElevated` and `TokenElevationType` together:
//!
//! | `TokenIsElevated` | `TokenElevationType` | The hub |
//! |---|---|---|
//! | 0 | `Limited` or `Default` | runs |
//! | 1 | `Full` | says "Restart BuildMed Hub from the Start menu" and quits |
//! | 1 | `Default` (UAC off, or the built-in Administrator) | warns once, then runs |
//! | query failed | | as `Full` |
//!
//! "Query failed" covers a token that can't be opened, either query failing,
//! and any pair the first three rows don't name (`0` with `Full`, `1` with
//! `Limited`, an unknown type): fail closed. The token check itself lives in
//! [`hub_engine::elevation`]; [`startup_for`] maps it to what the hub does at
//! startup.
//!
//! Quitting on the `Full` row is how the hub "refuses to launch products"
//! (#37): nothing else has started yet, so no download, Library write or
//! product launch can happen in an elevated hub.

pub use hub_engine::elevation::{Elevation, elevation};

/// The `Full` row's message. ADR 0004 says "Restart BuildMed Hub from the
/// Start menu"; the Start menu shortcut is optional in setup, so the message
/// also names the other ways to start it, down to the exe itself.
fn restart_message() -> String {
    let exe = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "BuildMed Hub.exe".to_owned());
    format!(
        "BuildMed Hub is running as administrator, so it won't start. Products \
        it launched would get full control of this PC.\n\n\
        Restart BuildMed Hub from the Start menu, a desktop shortcut or {exe}, \
        without \"Run as administrator\"."
    )
}

const ALWAYS_ELEVATED_WARNING: &str = "Windows is set to run apps as administrator.\n\n\
    User Account Control is off, or this is Windows' built-in Administrator \
    account, so BuildMed Hub runs with full rights on this PC. It will still \
    work. To run it with normal rights, turn User Account Control on or use \
    a standard account.";

/// What the hub does at startup, from the ADR's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    Run,
    /// Show the one-time warning, then run.
    WarnOnceThenRun,
    /// Show "Restart BuildMed Hub from the Start menu" and do nothing else.
    Refuse,
}

/// Maps a token reading to the ADR's row. A failed reading is the `Full` row.
pub fn startup_for(reading: std::io::Result<Elevation>) -> Startup {
    match reading {
        Ok(Elevation::Standard) => Startup::Run,
        Ok(Elevation::AlwaysElevated) => Startup::WarnOnceThenRun,
        Ok(Elevation::Elevated) | Err(_) => Startup::Refuse,
    }
}

/// Returns `true` when the hub may start, after any message the table asks for.
pub fn may_start() -> bool {
    match startup_for(elevation()) {
        Startup::Run => true,
        Startup::WarnOnceThenRun => {
            warn_once();
            true
        }
        Startup::Refuse => {
            show_error(&restart_message());
            false
        }
    }
}

/// Shows the always-elevated warning once per Windows user, remembered by a
/// marker file in the hub's local app data. If the marker can't be read or
/// written, the warning shows again next time, which is harmless.
fn warn_once() {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        show_error(ALWAYS_ELEVATED_WARNING);
        return;
    };
    let dir = std::path::Path::new(&local).join("org.buildmed.hub");
    let marker = dir.join("always-elevated-warning-shown");
    if marker.exists() {
        return;
    }
    show_error(ALWAYS_ELEVATED_WARNING);
    let _ = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&marker, b""));
}

#[cfg(windows)]
fn show_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};

    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide("BuildMed Hub"));
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONWARNING,
        )
    };
}

#[cfg(not(windows))]
fn show_error(message: &str) {
    eprintln!("{message}");
}

#[cfg(test)]
mod tests {
    use hub_engine::elevation::{
        Elevation, TYPE_DEFAULT, TYPE_FULL, TYPE_LIMITED, classify, elevation_from,
    };

    use super::{Startup, startup_for};

    /// Every row of ADR 0004's table, plus the pairs it sends to "query failed".
    #[test]
    fn classify_follows_the_adr_table() {
        let rows = [
            // Row 1: a split-token admin unelevated, or a standard user.
            ((0, TYPE_LIMITED), Some(Elevation::Standard)),
            ((0, TYPE_DEFAULT), Some(Elevation::Standard)),
            // Row 2: a split-token admin who elevated.
            ((1, TYPE_FULL), Some(Elevation::Elevated)),
            // Row 3: UAC off, or the built-in Administrator.
            ((1, TYPE_DEFAULT), Some(Elevation::AlwaysElevated)),
            // "Query failed": pairs no row names.
            ((0, TYPE_FULL), None),
            ((1, TYPE_LIMITED), None),
            ((0, 0), None),
            ((1, 0), None),
            ((0, 4), None),
            ((1, 4), None),
            ((0, -1), None),
            ((2, TYPE_FULL), None),
            ((2, TYPE_DEFAULT), None),
            ((u32::MAX, TYPE_LIMITED), None),
        ];
        for ((is_elevated, kind), expected) in rows {
            assert_eq!(
                classify(is_elevated, kind),
                expected,
                "TokenIsElevated {is_elevated}, TokenElevationType {kind}"
            );
        }
    }

    /// The table end to end, through the seam: what the hub does at startup.
    #[test]
    fn startup_follows_the_adr_table_through_the_seam() {
        let start = |is_elevated, kind| startup_for(elevation_from(|| Ok((is_elevated, kind))));
        assert_eq!(start(0, TYPE_LIMITED), Startup::Run);
        assert_eq!(start(0, TYPE_DEFAULT), Startup::Run);
        assert_eq!(start(1, TYPE_FULL), Startup::Refuse);
        assert_eq!(start(1, TYPE_DEFAULT), Startup::WarnOnceThenRun);
        assert_eq!(start(0, TYPE_FULL), Startup::Refuse);
        assert_eq!(start(1, TYPE_LIMITED), Startup::Refuse);
        assert_eq!(start(1, 7), Startup::Refuse);
    }

    /// A token that can't be opened, or a query that fails, is refused.
    #[test]
    fn a_failed_query_is_refused() {
        let failed = elevation_from(|| Err(std::io::Error::from_raw_os_error(5)));
        assert!(failed.is_err());
        assert_eq!(startup_for(failed), Startup::Refuse);
    }

    #[test]
    fn elevation_check_answers() {
        // CI runners may or may not be elevated; the check must answer either way.
        assert!(super::elevation().is_ok());
    }

    /// Run by hand to prove the real token query, unelevated and elevated:
    /// `BUILDMED_EXPECT_ELEVATION=standard|elevated cargo test -p buildmed-hub
    /// -- --ignored this_process`.
    #[test]
    #[ignore = "needs BUILDMED_EXPECT_ELEVATION and a prompt of that kind"]
    fn this_process_reads_as_expected() {
        let expected = match std::env::var("BUILDMED_EXPECT_ELEVATION").as_deref() {
            Ok("standard") => Elevation::Standard,
            Ok("elevated") => Elevation::Elevated,
            Ok("always-elevated") => Elevation::AlwaysElevated,
            other => panic!("set BUILDMED_EXPECT_ELEVATION, not {other:?}"),
        };
        assert_eq!(super::elevation().unwrap(), expected);
    }

    /// The `Full` row's message says why, and where to start the hub instead.
    #[test]
    fn the_refusal_says_why() {
        let message = super::restart_message();
        assert!(message.contains("running as administrator"), "{message}");
        assert!(message.contains("full control"), "{message}");
        assert!(message.contains("Start menu"), "{message}");
    }
}
