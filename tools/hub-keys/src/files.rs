//! Creating the ceremony's folders and files: always new, never through a
//! link, never over an existing file, and the private folder for its owner
//! only.

use std::io::Write;
use std::path::Path;

use hub_publish::key::in_git_tree;

use crate::{Error, PRIVATE_DIR};

/// How the private folder was locked down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lockdown {
    /// Only the current user can read it (Unix mode `0700`, or a Windows ACL
    /// for the current user alone).
    OwnerOnly,
    /// The drive or system didn't take the permissions (a FAT or exFAT USB
    /// stick has none). The keys are still encrypted by the password.
    NotApplied(String),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |e| Error::Io(path.to_owned(), e)
}

/// Checks the destination without creating it. Its parent must exist
/// outside any Git working tree, and even a dangling link counts as taken.
pub fn check_out(out: &Path) -> Result<(), Error> {
    match std::fs::symlink_metadata(out) {
        Ok(_) => return Err(Error::OutExists(out.to_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(out)(e)),
    }
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent = std::fs::canonicalize(parent).map_err(io(parent))?;
    if in_git_tree(&parent).map_err(io(&parent))? {
        return Err(Error::InRepo(out.to_owned()));
    }
    Ok(())
}

/// Only clean up a folder this call created, never an existing destination.
pub fn with_output<T>(out: &Path, write: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    check_out(out)?;
    create_dir(out, false)?;
    let result = write();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(out);
    }
    result
}

pub fn create_private(out: &Path) -> Result<Lockdown, Error> {
    let private = out.join(PRIVATE_DIR);
    create_dir(&private, true)?;
    Ok(lock_down(&private))
}

/// A new folder for public files.
pub fn create_public_dir(path: &Path) -> Result<(), Error> {
    create_dir(path, false)
}

fn create_dir(path: &Path, private: bool) -> Result<(), Error> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(if private { 0o700 } else { 0o755 });
    }
    #[cfg(not(unix))]
    let _ = private;
    builder.create(path).map_err(io(path))
}

/// Writes a new file readable by its owner only.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    write_new(path, bytes, true)
}

/// Writes a new public file.
pub fn write_public(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    write_new(path, bytes, false)
}

fn write_new(path: &Path, bytes: &[u8], private: bool) -> Result<(), Error> {
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if private { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path).map_err(io(path))?;
    file.write_all(bytes).map_err(io(path))?;
    file.sync_all().map_err(io(path))
}

#[cfg(unix)]
fn lock_down(private: &Path) -> Lockdown {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(private) {
        Ok(m) if m.permissions().mode() & 0o077 == 0 => Lockdown::OwnerOnly,
        Ok(_) => Lockdown::NotApplied("the drive doesn't keep file permissions".into()),
        Err(e) => Lockdown::NotApplied(e.to_string()),
    }
}

/// Replaces the folder's inherited ACL with one entry: full control for the
/// current user, inherited by the files written into it. Uses Windows' own
/// `icacls`, so no new crate.
#[cfg(windows)]
fn lock_down(private: &Path) -> Lockdown {
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(domain), Ok(name)) if !domain.is_empty() && !name.is_empty() => {
            format!("{domain}\\{name}")
        }
        _ => return Lockdown::NotApplied("couldn't tell who the current user is".into()),
    };
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let icacls = Path::new(&system).join("System32").join("icacls.exe");
    let result = std::process::Command::new(icacls)
        .arg(private)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("{user}:(OI)(CI)F"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match result {
        Ok(s) if s.success() => Lockdown::OwnerOnly,
        Ok(_) => Lockdown::NotApplied("the drive doesn't keep file permissions".into()),
        Err(e) => Lockdown::NotApplied(format!("couldn't run icacls: {e}")),
    }
}

#[cfg(not(any(unix, windows)))]
fn lock_down(_: &Path) -> Lockdown {
    Lockdown::NotApplied("not supported on this system".into())
}
