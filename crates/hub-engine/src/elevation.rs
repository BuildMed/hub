//! The elevation check (ADR 0004, "Elevation check (`IsElevated`)"), for
//! the engine's own refusal to launch a product from an elevated hub (#13).
//!
//! It is the table the hub applies at startup (#37,
//! `apps/hub/src-tauri/src/elevation.rs`), read the same way:
//!
//! | `TokenIsElevated` | `TokenElevationType` | Launching a product |
//! |---|---|---|
//! | 0 | `Limited` or `Default` | allowed |
//! | 1 | `Full` | refused |
//! | 1 | `Default` (UAC off, or the built-in Administrator) | allowed: the hub carries on after its one-time warning |
//! | query failed | | refused |
//!
//! The hub already quits on the refused rows before the engine runs; this is
//! the engine's second line, so no caller can launch elevated by mistake.
//! The hub links the engine since #14; its startup check can move onto this
//! copy (follow-up).

use std::io;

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

impl Elevation {
    /// Whether a product may be launched from a process with this token.
    pub fn may_launch(self) -> bool {
        matches!(self, Self::Standard | Self::AlwaysElevated)
    }

    /// Whether a headless cleanup command (`--remove-products`,
    /// `--delete-app-data`) may run with this token (ADR 0004, "Elevation
    /// check"): only the unelevated `Standard` row runs; `Elevated`,
    /// `AlwaysElevated` and a failed query all refuse.
    pub fn may_cleanup(self) -> bool {
        matches!(self, Self::Standard)
    }
}

/// `TokenElevationType`'s values (`TOKEN_ELEVATION_TYPE`).
pub const TYPE_DEFAULT: i32 = 1;
pub const TYPE_FULL: i32 = 2;
pub const TYPE_LIMITED: i32 = 3;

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
/// table doesn't name, is an error, which callers treat as elevated.
pub fn elevation_from(query: impl FnOnce() -> io::Result<(u32, i32)>) -> io::Result<Elevation> {
    let (is_elevated, elevation_type) = query()?;
    classify(is_elevated, elevation_type).ok_or_else(|| {
        io::Error::other(format!(
            "unexpected token elevation: TokenIsElevated {is_elevated}, \
            TokenElevationType {elevation_type}"
        ))
    })
}

/// Reads this process's token.
pub fn elevation() -> io::Result<Elevation> {
    elevation_from(query_token)
}

/// Reads `TokenIsElevated` and `TokenElevationType` from this process's token.
#[cfg(windows)]
fn query_token() -> io::Result<(u32, i32)> {
    use std::mem::size_of;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevation,
        TokenElevationType,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing,
    // and `raw` is a valid out-pointer for the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken succeeded, so `raw` is a handle we own.
    let token = unsafe { OwnedHandle::from_raw_handle(raw as _) };
    let token = token.as_raw_handle() as HANDLE;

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
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut elevation_type: TOKEN_ELEVATION_TYPE = 0;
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
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((elevation.TokenIsElevated, elevation_type))
}

/// macOS and Linux are development platforms until they come into scope
/// (ADR 0001). The stricter reading for them: root reads as elevated
/// through UAC, so the engine won't launch a product as root.
#[cfg(unix)]
fn query_token() -> io::Result<(u32, i32)> {
    // SAFETY: geteuid has no preconditions and can't fail.
    if unsafe { libc::geteuid() } == 0 {
        Ok((1, TYPE_FULL))
    } else {
        Ok((0, TYPE_DEFAULT))
    }
}

#[cfg(not(any(unix, windows)))]
fn query_token() -> io::Result<(u32, i32)> {
    Err(io::Error::other("no elevation check on this platform"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row of ADR 0004's table, plus pairs it sends to "query failed".
    #[test]
    fn classify_follows_the_adr_table() {
        let rows = [
            ((0, TYPE_LIMITED), Some(Elevation::Standard)),
            ((0, TYPE_DEFAULT), Some(Elevation::Standard)),
            ((1, TYPE_FULL), Some(Elevation::Elevated)),
            ((1, TYPE_DEFAULT), Some(Elevation::AlwaysElevated)),
            ((0, TYPE_FULL), None),
            ((1, TYPE_LIMITED), None),
            ((0, 0), None),
            ((1, 4), None),
            ((2, TYPE_FULL), None),
        ];
        for ((is_elevated, kind), expected) in rows {
            assert_eq!(
                classify(is_elevated, kind),
                expected,
                "{is_elevated}, {kind}"
            );
        }
    }

    #[test]
    fn only_the_standard_and_always_elevated_rows_may_launch() {
        assert!(Elevation::Standard.may_launch());
        assert!(Elevation::AlwaysElevated.may_launch());
        assert!(!Elevation::Elevated.may_launch());
        assert!(Elevation::Standard.may_cleanup());
        assert!(!Elevation::AlwaysElevated.may_cleanup());
        assert!(!Elevation::Elevated.may_cleanup());
        let failed = elevation_from(|| Err(io::Error::from_raw_os_error(5)));
        assert!(failed.is_err());
        assert!(elevation_from(|| Ok((1, TYPE_LIMITED))).is_err());
    }

    #[test]
    fn this_process_answers() {
        // CI runners may or may not be elevated; the check must answer either way.
        assert!(elevation().is_ok());
    }
}
