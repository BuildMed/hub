//! The tester key in Windows Credential Manager.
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

use super::{KeyStore, StoreError, StoreOp, TesterKey};

/// The credential's name, as Credential Manager lists it under
/// "Generic Credentials". Prefixed with the app identifier (ADR 0004).
pub const TARGET: &str = "org.buildmed.hub/tester-key";
const USER_NAME: &str = "BuildMed tester";
const COMMENT: &str = "BuildMed Hub tester key";

/// The user's Windows Credential Manager.
#[derive(Debug)]
pub struct CredentialManager {
    target: Vec<u16>,
}

impl CredentialManager {
    /// The hub's own credential, [`TARGET`].
    pub fn new() -> Self {
        Self::for_target(TARGET)
    }

    /// A credential under another name. Tests use a throwaway name so they
    /// never touch a tester's real key.
    pub fn for_target(target: &str) -> Self {
        Self {
            target: wide(target),
        }
    }
}

impl Default for CredentialManager {
    fn default() -> Self {
        Self::new()
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn last_error(op: StoreOp) -> StoreError {
    // SAFETY: reads the calling thread's last-error value; no preconditions.
    let code = unsafe { GetLastError() };
    StoreError::Os { op, code }
}

impl KeyStore for CredentialManager {
    fn load(&self) -> Result<Option<TesterKey>, StoreError> {
        self.read_text()?
            .map(|text| TesterKey::parse(text).map_err(|_| StoreError::Corrupt))
            .transpose()
    }

    fn save(&self, key: &TesterKey) -> Result<(), StoreError> {
        self.write_text(key.expose(), USER_NAME, COMMENT)
    }

    fn delete(&self) -> Result<(), StoreError> {
        self.remove()
    }
}

// The account session uses its own target and labels in the same per-user vault.
impl CredentialManager {
    pub(crate) fn read_text(&self) -> Result<Option<String>, StoreError> {
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16 and outlives the call;
        // `credential` receives a buffer we free with `CredFree` below.
        let ok = unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let error = last_error(StoreOp::Read);
            return match error {
                StoreError::Os {
                    code: ERROR_NOT_FOUND,
                    ..
                } => Ok(None),
                error => Err(error),
            };
        }
        // SAFETY: on success `credential` points to a valid CREDENTIALW whose
        // blob is `CredentialBlobSize` bytes (or null when the size is 0).
        // The buffer is the system's own writable allocation. The bytes are
        // copied, then wiped, before the buffer is freed, exactly once.
        let bytes = unsafe {
            let c = &*credential;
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
            bytes
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| StoreError::Corrupt)
    }

    pub(crate) fn write_text(
        &self,
        text: &str,
        user: &str,
        comment: &str,
    ) -> Result<(), StoreError> {
        let blob = text.as_bytes();
        if blob.len()
            > windows_sys::Win32::Security::Credentials::CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
        {
            return Err(StoreError::Corrupt);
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
            return Err(last_error(StoreOp::Save));
        }
        Ok(())
    }

    pub(crate) fn remove(&self) -> Result<(), StoreError> {
        // SAFETY: `target` is NUL-terminated UTF-16 and outlives the call.
        if unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            return match last_error(StoreOp::Remove) {
                StoreError::Os {
                    code: ERROR_NOT_FOUND,
                    ..
                } => Ok(()),
                error => Err(error),
            };
        }
        Ok(())
    }
}
