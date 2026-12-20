//! Windows shell folders, including redirected locations. Always use the
//! current user's token and release the shell's allocation on every path.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT,
    SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

pub fn program_files() -> io::Result<PathBuf> {
    known(&FOLDERID_ProgramFiles)
}

pub fn program_data() -> io::Result<PathBuf> {
    known(&FOLDERID_ProgramData)
}

pub fn local_app_data() -> io::Result<PathBuf> {
    known(&FOLDERID_LocalAppData)
}

fn known(id: &GUID) -> io::Result<PathBuf> {
    let mut raw = null_mut();
    // SAFETY: the shell returns a NUL-terminated wide string on success.
    // Its allocation is ours to free, even when the call fails.
    unsafe {
        let hr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, null_mut(), &mut raw);
        let result = if hr < 0 || raw.is_null() {
            Err(io::Error::other(format!(
                "known folder unavailable ({hr:#x})"
            )))
        } else {
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            Ok(PathBuf::from(OsString::from_wide(
                std::slice::from_raw_parts(raw, len),
            )))
        };
        CoTaskMemFree(raw.cast());
        result
    }
}
