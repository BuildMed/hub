//! The startup elevation check (ADR 0004, "Common rules", `IsElevated`).
//!
//! The installer runs as administrator, but the hub downloads and runs
//! products, so it keeps the player's normal rights. It reads
//! `TokenIsElevated` and `TokenElevationType` together:
//!
//! | `TokenIsElevated` | `TokenElevationType` | The hub |
//! |---|---|---|
//! | 0 | any | runs |
//! | 1 | `Full` | says "Restart BuildMed Hub from the Start menu" and quits |
//! | 1 | `Default` (UAC off, or the built-in Administrator) | warns once, then runs |
//!
//! A failed query counts as elevated (`Full`): fail closed.

/// How this process's token relates to administrator rights.
// Only the Windows check reads a token; on macOS and Linux every start is
// `Standard` until they come into scope (ADR 0001).
#[cfg_attr(not(windows), allow(dead_code))]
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

/// Reads this process's token.
#[cfg(windows)]
pub fn elevation() -> std::io::Result<Elevation> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevation,
        TokenElevationType, TokenElevationTypeDefault,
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

    if let Some(error) = error {
        return Err(error);
    }
    Ok(match (elevation.TokenIsElevated != 0, elevation_type) {
        (false, _) => Elevation::Standard,
        (true, kind) if kind == TokenElevationTypeDefault => Elevation::AlwaysElevated,
        (true, _) => Elevation::Elevated,
    })
}

/// macOS and Linux are checked when they come into scope (ADR 0001).
#[cfg(not(windows))]
pub fn elevation() -> std::io::Result<Elevation> {
    Ok(Elevation::Standard)
}

/// The `Full` row's message. ADR 0004 says "Restart BuildMed Hub from the
/// Start menu"; the Start menu shortcut is optional in setup, so the message
/// also names the other ways to start it, down to the exe itself.
fn restart_message() -> String {
    let exe = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "BuildMed Hub.exe".to_owned());
    format!(
        "BuildMed Hub doesn't run as administrator.\n\n\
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
    use super::{Elevation, Startup, startup_for};

    #[test]
    fn elevation_check_answers() {
        // CI runners may or may not be elevated; the check must answer either way.
        assert!(super::elevation().is_ok());
    }

    #[test]
    fn startup_follows_the_adr_table() {
        assert_eq!(startup_for(Ok(Elevation::Standard)), Startup::Run);
        assert_eq!(startup_for(Ok(Elevation::Elevated)), Startup::Refuse);
        assert_eq!(
            startup_for(Ok(Elevation::AlwaysElevated)),
            Startup::WarnOnceThenRun
        );
        let failed = std::io::Error::other("query failed");
        assert_eq!(startup_for(Err(failed)), Startup::Refuse);
    }
}
