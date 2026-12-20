//! The filesystem seam for the Library and `state\` (ADR 0004, "Safe path
//! handling").
//!
//! Every operation names its target as a folder handle and one name, never as
//! a path, so a folder can't be swapped for a link between a check and its
//! use. A reparse point (junction, symlink, mount point) or a Unix symlink is
//! refused, never followed: [`FsError::Unsafe`].
//!
//! [`OsFs`] is the real one: on Windows, `NtCreateFile` relative to the
//! parent's handle with `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT`; on
//! Unix, `openat` with `O_NOFOLLOW`. Tests wrap it to inject failures.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

/// Why a filesystem operation failed.
#[derive(Debug, Error)]
pub enum FsError {
    #[error("not found")]
    NotFound,
    #[error("already exists")]
    Exists,
    /// A sharing or lock violation, or an entry pending deletion.
    #[error("file or folder in use")]
    InUse,
    /// A reparse point or link, or an entry of the wrong kind (a file where a
    /// folder was expected, say), or a name that isn't one plain component.
    #[error("a link, reparse point or unexpected kind of entry")]
    Unsafe,
    /// A volume whose file system the engine doesn't support: on Windows,
    /// anything but NTFS (ADR 0004, "Drives").
    #[error("the drive's file system is {0}; BuildMed Hub needs an NTFS drive")]
    Unsupported(String),
    #[error(transparent)]
    Io(io::Error),
}

impl From<io::Error> for FsError {
    fn from(e: io::Error) -> Self {
        #[cfg(windows)]
        if windows::is_in_use(&e) {
            return Self::InUse;
        }
        match e.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::AlreadyExists => Self::Exists,
            _ => Self::Io(e),
        }
    }
}

/// Whether a committed rename is known to be on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Durability {
    /// Flushed: the rename survives a power cut.
    Durable,
    /// The rename happened, but flushing it failed: a power cut now may still
    /// undo it. Keep whatever the old name pointed to until it is retried.
    Uncertain(String),
}

/// What kind of entry a folder holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    /// A reparse point, symlink, device or anything else that is neither.
    Other,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
}

/// What an opened file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMeta {
    pub len: u64,
    /// The Unix permission bits (`mode & 0o7777`); `None` on Windows.
    pub mode: Option<u32>,
    /// The hard-link count.
    pub links: u64,
}

/// The operations the Library and `state\` need, all relative to an open
/// folder handle. Names are single components; anything else is
/// [`FsError::Unsafe`].
pub trait Fs: Send + Sync {
    /// An open folder.
    type Dir: Send + Sync;

    /// Opens an absolute folder path, walking from the volume root one
    /// component at a time and refusing any link or reparse point on the way.
    fn open_path(&self, path: &Path) -> Result<Self::Dir, FsError>;
    /// Opens the folder `name` in `parent`.
    fn open_dir(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError>;
    /// Creates the folder `name` in `parent` and opens it; [`FsError::Exists`]
    /// if anything is there already.
    fn create_dir(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError>;
    /// Lists a folder, without `.` and `..`. Names that aren't valid Unicode
    /// are left out.
    fn list(&self, dir: &Self::Dir) -> Result<Vec<DirEntry>, FsError>;
    /// Lists a folder like [`Fs::list`], but a name that isn't valid Unicode
    /// is [`FsError::Unsafe`] rather than left out, so a check that must see
    /// every entry (launching, #13) fails closed.
    fn list_strict(&self, dir: &Self::Dir) -> Result<Vec<DirEntry>, FsError>;
    /// Opens the folder `name` in `parent` and **pins** it like
    /// [`Fs::open_pinned`]: while the handle is open nobody can rename or
    /// delete it (on Windows, a handle that doesn't share delete), so a path
    /// through it keeps naming the same folder. On Unix it is [`Fs::open_dir`].
    fn open_dir_pinned(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError>;
    /// Pins an existing directory with permission to rename and delete it
    /// through this same handle. On Unix the operations check its identity.
    fn open_dir_for_removal(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError>;
    /// Unlinks only a file or link, never recursing if a directory was substituted.
    fn remove_leaf(&self, parent: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Creates the folder `name` in `parent` like [`Fs::create_dir`], and pins
    /// it like [`Fs::open_dir_pinned`], so nobody else can rename, delete or
    /// replace it while the handle is open. [`Fs::rename_open_dir`] renames
    /// it through this handle. On Unix it is [`Fs::create_dir`].
    fn create_dir_pinned(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError>;
    /// Renames the open folder `dir`, which is `name` in `parent`, to
    /// `to_name` in `to`, never replacing anything there. On Windows the
    /// folder is named by its handle, so whatever has since been put at
    /// `name` is never what moves; `name` is used on Unix only, where a
    /// rename takes a name (and the folder's identity is checked first).
    fn rename_open_dir(
        &self,
        dir: &Self::Dir,
        parent: &Self::Dir,
        name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError>;
    /// Removes the open folder `dir`, which is `name` in `parent`, and
    /// everything in it, then closes it. On Windows it is deleted through its
    /// handle and its contents relative to it, so whatever else has come to
    /// be at `name` is never touched; on Unix `name` is removed only while it
    /// is still the open folder ([`FsError::Unsafe`] otherwise).
    fn remove_open_dir(
        &self,
        dir: Self::Dir,
        parent: &Self::Dir,
        name: &str,
    ) -> Result<(), FsError>;
    /// Removes the open file `file`, which [`Fs::create_new`] made as `name`
    /// in `parent`, like [`Fs::remove_open_dir`].
    fn remove_open_file(&self, file: File, parent: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Flushes the plain file `name` and its folder's entry for it to disk:
    /// on Windows `FlushFileBuffers` (which commits NTFS's log), on Unix
    /// `fsync` of the file and the folder.
    fn sync_file(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Opens the plain file `name` for reading.
    fn open_read(&self, dir: &Self::Dir, name: &str) -> Result<(File, FileMeta), FsError>;
    /// Opens the plain file `name` for reading and **pins** it: while the
    /// handle is open, nobody may write, rename or delete it (on Windows, a
    /// handle that shares read only; a folder above an open file can't be
    /// renamed either). Launching (#13) hashes the entry executable through
    /// this handle and keeps it open until the process has started. Unix has
    /// no such sharing modes; there it is [`Fs::open_read`].
    fn open_pinned(&self, dir: &Self::Dir, name: &str) -> Result<(File, FileMeta), FsError>;
    /// Creates the new file `name` for writing (never opening an existing one).
    /// On Unix its mode is exactly 0o755 or 0o644. On Windows, while the
    /// handle is open nobody else may write, rename or delete the file (it
    /// shares read only), and [`Fs::commit_file`] can rename it by handle.
    fn create_new(&self, dir: &Self::Dir, name: &str, executable: bool) -> Result<File, FsError>;
    /// Renames the open file `file`, which [`Fs::create_new`] made as `name`
    /// in `parent`, over `to_name` in `to` (replacing it, even while a reader
    /// has it open), then flushes the rename. On Windows the file is named
    /// by its handle, so nothing put at `name` since can be what lands; on
    /// Unix (development only) the name is renamed once its identity is
    /// checked. An error means nothing was renamed; a failed flush after the
    /// rename is [`Durability::Uncertain`], never an error.
    fn commit_file(
        &self,
        file: &File,
        parent: &Self::Dir,
        name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<Durability, FsError>;
    /// Opens the plain file `name` for reading and writing, creating it if it
    /// is missing. Only for lock files. On Windows nobody can rename or
    /// delete it while the handle is open (it doesn't share delete), so a
    /// lock held on it can't be sidestepped by moving it and making another.
    fn open_lock_file(&self, dir: &Self::Dir, name: &str) -> Result<File, FsError>;
    /// Makes `to_name` in `to` a new hard link to the plain file `from_name` in `from`.
    fn hard_link(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError>;
    /// Renames a file or folder, replacing an existing file at the target.
    fn rename(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError>;
    /// Removes the entry `name` and, for a folder, everything in it. A link or
    /// reparse point is removed itself, never followed.
    fn remove(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Removes the plain regular file `name` in `dir`, refusing directories,
    /// links and reparse points ([`FsError::Unsafe`]).
    fn remove_file(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Removes the empty real folder `name` in `dir`, refusing non-empty
    /// folders, files, links and reparse points.
    fn remove_empty_dir(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError>;
    /// Makes the folder's entries durable (Unix `fsync`). On Windows, NTFS
    /// journals metadata in order, and flushing the file renamed last commits
    /// it ([`Fs::rename`] does that), so this does nothing there.
    fn sync_dir(&self, dir: &Self::Dir) -> Result<(), FsError>;
    /// Bytes free for this user on the folder's volume.
    fn free_space(&self, dir: &Self::Dir) -> Result<u64, FsError>;
    /// An ID for the folder's volume that stays the same while it is mounted
    /// elsewhere (the NTFS volume serial number; `st_dev` on Unix).
    fn volume_id(&self, dir: &Self::Dir) -> Result<String, FsError>;
    /// The folder's canonical absolute path, as the OS resolves its handle.
    fn path_of(&self, dir: &Self::Dir) -> Result<PathBuf, FsError>;
    /// Whether the plain file `name` in `dir` is currently open or mapped by
    /// any process (across users and hub restarts). On Windows this opens
    /// `name` without following reparse points and queries
    /// `FileProcessIdsUsingFileInformation`; on Unix (development only) it
    /// checks the entry without following symlinks and returns `Ok(false)`.
    fn file_in_use(&self, dir: &Self::Dir, name: &str) -> Result<bool, FsError>;
    /// Whether the open folder `dir` has any other open handle referencing it
    /// (for example, another process's working directory). On Windows this
    /// queries `FileProcessIdsUsingFileInformation` on `dir` itself (which
    /// excludes `dir`'s own handle); on Unix (development only) it returns
    /// `Ok(false)`.
    fn dir_in_use(&self, dir: &Self::Dir) -> Result<bool, FsError>;
}

/// The real filesystem.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsFs;

/// A name that is one plain component on every platform.
pub(crate) fn plain_name(name: &str) -> Result<&str, FsError> {
    let bad =
        name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0', ':']);
    if bad { Err(FsError::Unsafe) } else { Ok(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_single_plain_components() {
        assert!(plain_name("medsim").is_ok());
        assert!(plain_name(".hub").is_ok());
        assert!(plain_name("~build").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "c:", "a\0"] {
            assert!(matches!(plain_name(bad), Err(FsError::Unsafe)), "{bad:?}");
        }
    }
}
