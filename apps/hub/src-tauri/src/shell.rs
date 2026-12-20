//! What Settings asks of Windows itself (#36): showing a Library in File
//! Explorer, and starting the hub when the player signs in to Windows.
//!
//! - **Open folder** uses the shell's `explore` verb, which only opens
//!   folders: a path that names a file is refused rather than run.
//! - **Start with Windows** is a value under the player's own
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`: per user, no admin,
//!   off until the player turns it on. It starts the exe that is running now,
//!   quoted, with no arguments.

/// The `Run` value's name.
pub const RUN_VALUE: &str = "BuildMed Hub";

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn explore(folder: &Path) -> std::io::Result<()> {
        let path: Vec<u16> = folder
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        execute("explore", &path)
    }

    pub fn open_browser(url: &str) -> std::io::Result<()> {
        execute("open", &wide(url))
    }

    fn execute(verb: &str, path: &[u16]) -> std::io::Result<()> {
        let verb = wide(verb);
        // SAFETY: every string is NUL-terminated and outlives the call; no
        // window owns the request.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success.
        if result as isize > 32 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "ShellExecuteW returned {}",
                result as isize
            )))
        }
    }

    pub fn run_value(name: &str) -> std::io::Result<Option<String>> {
        let key = wide(RUN_KEY);
        let value = wide(name);
        let mut len: u32 = 0;
        // SAFETY: a size query: no buffer, `len` receives the byte count.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(status as i32));
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `len` bytes; the value is a NUL-terminated string.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(status as i32));
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(Some(String::from_utf16_lossy(&buf[..end])))
    }

    pub fn set_run_value(name: &str, command: Option<&str>) -> std::io::Result<()> {
        let key = wide(RUN_KEY);
        let value = wide(name);
        // SAFETY: NUL-terminated strings; the data is `data.len() * 2` bytes.
        let status = unsafe {
            match command {
                Some(command) => {
                    let data = wide(command);
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        key.as_ptr(),
                        value.as_ptr(),
                        REG_SZ,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32,
                    )
                }
                None => RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()),
            }
        };
        if status == ERROR_SUCCESS || (command.is_none() && status == ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(status as i32))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! Development on other OSes: nothing to open or register.

    use std::path::Path;

    fn unsupported() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::Unsupported, "Windows only")
    }

    pub fn open_browser(_url: &str) -> std::io::Result<()> {
        Err(unsupported())
    }

    pub fn explore(_folder: &Path) -> std::io::Result<()> {
        Err(unsupported())
    }

    pub fn run_value(_name: &str) -> std::io::Result<Option<String>> {
        Ok(None)
    }

    pub fn set_run_value(_name: &str, _command: Option<&str>) -> std::io::Result<()> {
        Err(unsupported())
    }
}

pub use imp::{explore, open_browser};

/// The `Run` command for the exe running now: its path, quoted.
fn run_command() -> std::io::Result<String> {
    let exe = std::env::current_exe()?;
    Ok(format!("\"{}\"", exe.display()))
}

/// Whether the hub starts with Windows for this player.
pub fn starts_with_windows() -> bool {
    starts_with_windows_as(RUN_VALUE)
}

fn starts_with_windows_as(name: &str) -> bool {
    imp::run_value(name).ok().flatten().is_some()
}

/// Turns starting with Windows on or off, and returns the new state.
pub fn set_starts_with_windows(on: bool) -> std::io::Result<bool> {
    set_starts_with_windows_as(RUN_VALUE, on)
}

fn set_starts_with_windows_as(name: &str, on: bool) -> std::io::Result<bool> {
    let command = if on { Some(run_command()?) } else { None };
    imp::set_run_value(name, command.as_deref())?;
    Ok(starts_with_windows_as(name))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_run_value_is_written_quoted_and_removed() {
        // A value of the test's own, so the player's real setting is never touched.
        let name = format!("BuildMed Hub test {}", std::process::id());
        assert!(!starts_with_windows_as(&name));
        assert!(set_starts_with_windows_as(&name, true).unwrap());
        let stored = imp::run_value(&name).unwrap().unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(stored, format!("\"{}\"", exe.display()));
        assert!(!set_starts_with_windows_as(&name, false).unwrap());
        // Turning it off twice is fine.
        assert!(!set_starts_with_windows_as(&name, false).unwrap());
        assert_eq!(imp::run_value(&name).unwrap(), None);
    }
}
