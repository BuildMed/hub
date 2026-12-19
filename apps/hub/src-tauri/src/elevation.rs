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
//! `Limited`, an unknown type): fail closed. [`classify`] is the table;
//! [`elevation_from`] is the seam the tests drive.
//!
//! Quitting on the `Full` row is how the hub "refuses to launch products"
//! (#37): nothing else has started yet, so no download, Library write or
//! product launch can happen in an elevated hub.

/// How this process's token relates to administrator rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// A normal, unelevated token.
    Standard,
    /// Elevated through UAC ("Run as administrator").
    Elevated,
    /// Elevated with no split token: UAC is off, or this is the built-in
    /// Administrator account, so every process the user starts is elevated.
    AlwaysElevated,
}

/// `TokenElevationType`'s values (`TOKEN_ELEVATION_TYPE`).
const TYPE_DEFAULT: i32 = 1;
const TYPE_FULL: i32 = 2;
const TYPE_LIMITED: i32 = 3;

/// ADR 0004's table: `TokenIsElevated` and `TokenElevationType` read
/// together. `None` is the "query failed" row: a pair no other row names.
pub fn classify(is_elevated: u32, elevation_type: i32) -> Option<Elevation> {
    match (is_elevated, elevation_type) {
        (0, TYPE_LIMITED | TYPE_DEFAULT) => Some(Elevation::Standard),
        (1, TYPE_FULL) => Some(Elevation::Elevated),
        (1, TYPE_DEFAULT) => Some(Elevation::AlwaysElevated),
        _ => None,
    }
}

/// Applies [`classify`] to a token reading. A failed query, or a pair the
/// table doesn't name, is an error, which the callers treat as elevated.
pub fn elevation_from(
    query: impl FnOnce() -> std::io::Result<(u32, i32)>,
) -> std::io::Result<Elevation> {
    let (is_elevated, elevation_type) = query()?;
    classify(is_elevated, elevation_type).ok_or_else(|| {
        std::io::Error::other(format!(
            "unexpected token elevation: TokenIsElevated {is_elevated}, \
            TokenElevationType {elevation_type}"
        ))
    })
}

/// Reads this process's token, from ADR 0004's table.
pub fn elevation() -> std::io::Result<Elevation> {
    elevation_from(query_token)
}

/// Reads `TokenIsElevated` and `TokenElevationType` from this process's token.
#[cfg(windows)]
fn query_token() -> std::io::Result<(u32, i32)> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevation,
        TokenElevationType,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing,
    // and `token` is a valid out-pointer for the duration of the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // SAFETY: `token` is open with TOKEN_QUERY; the buffer is a TOKEN_ELEVATION
    // of exactly the size passed in.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    let mut error = (ok == 0).then(std::io::Error::last_os_error);

    let mut elevation_type: TOKEN_ELEVATION_TYPE = 0;
    if error.is_none() {
        // SAFETY: as above, with a TOKEN_ELEVATION_TYPE buffer of the size passed in.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenElevationType,
                (&raw mut elevation_type).cast(),
                size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                &mut returned,
            )
        };
        error = (ok == 0).then(std::io::Error::last_os_error);
    }
    // SAFETY: `token` was opened above and is closed exactly once.
    unsafe { CloseHandle(token) };

    match error {
        Some(error) => Err(error),
        None => Ok((elevation.TokenIsElevated, elevation_type)),
    }
}

/// macOS and Linux are checked when they come into scope (ADR 0001); until
/// then they read as a standard user's token.
#[cfg(not(windows))]
fn query_token() -> std::io::Result<(u32, i32)> {
    Ok((0, TYPE_DEFAULT))
}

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
    use super::{
        Elevation, Startup, TYPE_DEFAULT, TYPE_FULL, TYPE_LIMITED, classify, elevation_from,
        startup_for,
    };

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
