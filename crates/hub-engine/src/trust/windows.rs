//! Windows trust state (ADRs 0004 and 0005). Only the installer writes the
//! machine anchor. Each user serialises trust decisions on a separate file
//! that survives atomic replacement of the checkpoint.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, IsWellKnownSid,
    OWNER_SECURITY_INFORMATION, PSID, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

use super::{LockedCheckpoint, TrustStore, state::MAX_STATE_LEN};
use crate::install::fs::{Durability, Fs, FsError, OsFs};

type Dir = <OsFs as Fs>::Dir;
const APP: &str = "org.buildmed.hub";
const CHECKPOINT: &str = "checkpoint.json";

#[derive(Debug, Clone)]
pub struct WindowsTrustStore {
    program_data: PathBuf,
    local_app_data: PathBuf,
}

impl WindowsTrustStore {
    /// Resolve both roots from the shell. No paths come from the environment,
    /// command line, settings or the user-writable Hub index.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            program_data: known(&FOLDERID_ProgramData)?,
            local_app_data: known(&FOLDERID_LocalAppData)?,
        })
    }

    /// For excluding this folder from Library choices. I/O walks by handle.
    pub fn checkpoint_dir(&self) -> PathBuf {
        self.local_app_data.join(APP).join("trust")
    }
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

/// Setup gives only SYSTEM and Administrators write access. Check both the
/// owner and the grants on the opened object. Accept the installer's plain
/// ACEs only, failing closed on unknown forms and null DACLs.
fn protected(handle: &impl AsRawHandle, allowed: u32) -> io::Result<()> {
    let mut descriptor = null_mut();
    let mut owner = null_mut();
    let mut acl = null_mut();
    // SAFETY: the handle remains open. Owner and ACL point into descriptor.
    let error = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: both pointers refer into the descriptor until LocalFree.
    unsafe {
        let result = check_acl(owner, acl, allowed);
        LocalFree(descriptor);
        result
    }
}

/// SAFETY: owner and ACL must be null or come from a live Windows security descriptor.
unsafe fn check_acl(owner: PSID, acl: *const ACL, allowed: u32) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe machine trust owner or permissions",
        )
    };
    // SAFETY: GetAce returns an entry in the supplied ACL. Only plain
    // allow ACEs have the layout read below.
    unsafe {
        let admin = |sid| {
            IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
        };
        if owner.is_null() || !admin(owner) || acl.is_null() {
            return Err(denied());
        }
        for index in 0..u32::from((*acl).AceCount) {
            let mut ace = null_mut();
            if GetAce(acl, index, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            match u32::from((*ace.cast::<ACE_HEADER>()).AceType) {
                ACCESS_DENIED_ACE_TYPE => continue,
                ACCESS_ALLOWED_ACE_TYPE => {
                    let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
                    let sid = std::ptr::addr_of_mut!((*allow).SidStart).cast();
                    if (*allow).Mask & !allowed != 0 && !admin(sid) {
                        return Err(denied());
                    }
                }
                _ => return Err(denied()),
            }
        }
        Ok(())
    }
}

fn optional<T>(result: Result<T, FsError>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(FsError::NotFound) => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

fn single_file(dir: &Dir, name: &str) -> io::Result<Option<File>> {
    match optional(OsFs.open_pinned(dir, name))? {
        Some((file, meta)) if meta.links == 1 => Ok(Some(file)),
        Some(_) => Err(io::Error::other(FsError::Unsafe)),
        None => Ok(None),
    }
}

fn bounded(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_STATE_LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_STATE_LEN {
        return Err(io::Error::other("trust state exceeds 4 MiB"));
    }
    Ok(bytes)
}

impl TrustStore for WindowsTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        let mut dir = OsFs
            .open_path(&self.program_data)
            .map_err(io::Error::other)?;
        for name in ["BuildMed", "Hub", "trust"] {
            let Some(child) = optional(dir.trust_child(name, false))? else {
                return Ok(None);
            };
            let read = if name == "trust" {
                FILE_GENERIC_READ
            } else {
                FILE_GENERIC_READ | FILE_GENERIC_EXECUTE
            };
            protected(&child, read)?;
            dir = child;
        }
        let Some(file) = single_file(&dir, "anchor.json")? else {
            return Ok(None);
        };
        protected(&file, FILE_GENERIC_READ)?;
        bounded(file).map(Some)
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        let root = Dir::resolved_user_folder(&self.local_app_data).map_err(io::Error::other)?;
        let app = root.trust_child(APP, true).map_err(io::Error::other)?;
        let dir = app.trust_child("trust", true).map_err(io::Error::other)?;
        let lock = OsFs
            .open_lock_file(&dir, "checkpoint.lock")
            .map_err(io::Error::other)?;
        lock.lock()?;
        Ok(Box::new(Guard {
            _lock: lock,
            dir,
            _app: app,
            _root: root,
        }))
    }
}

// No handle shares delete. Pin the same path for every read and write, even
// when an earlier save already renamed a new checkpoint into place.
struct Guard {
    _lock: File,
    dir: Dir,
    _app: Dir,
    _root: Dir,
}

impl LockedCheckpoint for Guard {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        single_file(&self.dir, CHECKPOINT)?.map(bounded).transpose()
    }

    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > MAX_STATE_LEN {
            return Err(io::Error::other("checkpoint exceeds 4 MiB"));
        }
        // Refuse a link at the destination even if the caller never read it.
        single_file(&self.dir, CHECKPOINT)?;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Limit retries so a directory full of planted names cannot keep the
        // caller holding the checkpoint lock indefinitely.
        let (name, mut file) = (0..32)
            .find_map(|_| {
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let name = format!("{CHECKPOINT}.{}-{n}.tmp", std::process::id());
                match OsFs.create_new(&self.dir, &name, false) {
                    Ok(file) => Some(Ok((name, file))),
                    Err(FsError::Exists) => None, // orphan left by a crash
                    Err(e) => Some(Err(io::Error::other(e))),
                }
            })
            .unwrap_or_else(|| Err(io::Error::other("no free checkpoint temporary name")))?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            OsFs.commit_file(&file, &self.dir, &name, &self.dir, CHECKPOINT)
                .map_err(io::Error::other)
        })();
        match result {
            Ok(Durability::Durable) => Ok(()),
            // Already renamed. Never delete the committed file on flush failure.
            Ok(Durability::Uncertain(error)) => Err(io::Error::other(error)),
            Err(e) => {
                let _ = OsFs.remove_open_file(file, &self.dir, &name);
                Err(e)
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;
#[cfg(test)]
mod tests;
