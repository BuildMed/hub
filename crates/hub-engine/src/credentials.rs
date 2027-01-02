//! Per-user text credentials in Windows Credential Manager.
//!
//! A generic credential in the signed-in user's own vault, so it is per user
//! even though the hub installs per machine (ADR 0004), and saving it needs
//! no administrator rights. It persists on this PC only
//! (`CRED_PERSIST_LOCAL_MACHINE`): it doesn't roam with the profile.

use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

/// What is saved under one target.
pub(crate) struct Saved {
    pub(crate) text: String,
    pub(crate) user: String,
    pub(crate) comment: String,
}

pub(crate) enum CredentialError {
    Os(u32),
    Corrupt,
}

/// The user's Windows Credential Manager.
#[derive(Debug)]
pub struct CredentialManager {
    target: Vec<u16>,
}

impl CredentialManager {
    pub fn for_target(target: &str) -> Self {
        Self {
            target: wide(target),
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// # Safety
/// `text` is null or NUL-terminated.
unsafe fn from_wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: every unit up to the NUL may be read.
    unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    }
}

fn last_error() -> CredentialError {
    // SAFETY: reads the calling thread's last-error value; no preconditions.
    let code = unsafe { GetLastError() };
    CredentialError::Os(code)
}

impl CredentialManager {
    pub(crate) fn read_text(&self) -> Result<Option<String>, CredentialError> {
        Ok(self.read()?.map(|saved| saved.text))
    }

    pub(crate) fn read(&self) -> Result<Option<Saved>, CredentialError> {
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16 and outlives the call;
        // `credential` receives a buffer we free with `CredFree` below.
        let ok = unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let error = last_error();
            return match error {
                CredentialError::Os(ERROR_NOT_FOUND) => Ok(None),
                error => Err(error),
            };
        }
        // SAFETY: on success `credential` points to a valid CREDENTIALW whose
        // blob is `CredentialBlobSize` bytes (or null when the size is 0)
        // and whose `UserName` and `Comment` are null or NUL-terminated UTF-16.
        // The buffer is the system's own writable allocation. The bytes are
        // copied, then wiped, before the buffer is freed, exactly once.
        let (bytes, user, comment) = unsafe {
            let c = &*credential;
            let (user, comment) = (from_wide(c.UserName), from_wide(c.Comment));
            let bytes = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                let blob =
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                        .to_vec();
                // Wipe Windows' copy before freeing it, as Microsoft advises.
                for i in 0..c.CredentialBlobSize as usize {
                    ptr::write_volatile(c.CredentialBlob.add(i), 0);
                }
                blob
            };
            CredFree(credential.cast());
            (bytes, user, comment)
        };
        String::from_utf8(bytes)
            .map(|text| {
                Some(Saved {
                    text,
                    user,
                    comment,
                })
            })
            .map_err(|_| CredentialError::Corrupt)
    }

    pub(crate) fn write_text(
        &self,
        text: &str,
        user: &str,
        comment: &str,
    ) -> Result<(), CredentialError> {
        let blob = text.as_bytes();
        if blob.len()
            > windows_sys::Win32::Security::Credentials::CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
        {
            return Err(CredentialError::Corrupt);
        }
        let mut user = wide(user);
        let mut comment = wide(comment);
        let mut target = self.target.clone();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: comment.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            // CredWriteW only reads the blob; the field is `*mut` in the API.
            CredentialBlob: blob.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer in `credential` refers to a live buffer above
        // that outlives the call; CredWriteW copies what it keeps.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    pub(crate) fn remove(&self) -> Result<(), CredentialError> {
        // SAFETY: `target` is NUL-terminated UTF-16 and outlives the call.
        if unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            return match last_error() {
                CredentialError::Os(ERROR_NOT_FOUND) => Ok(()),
                error => Err(error),
            };
        }
        Ok(())
    }
}
