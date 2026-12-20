//! [`OsFs`] on Unix: `openat` and friends relative to folder descriptors,
//! with `O_NOFOLLOW`, so no symlink is ever followed. macOS and Linux are
//! development platforms; Windows is the one that ships.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::{DirEntry, Durability, EntryKind, FileMeta, Fs, FsError, OsFs, plain_name};

/// An open folder: an `O_DIRECTORY` descriptor and the path it was reached by.
#[derive(Debug)]
pub struct Dir {
    fd: OwnedFd,
    path: PathBuf,
}

fn cname(name: &str) -> Result<CString, FsError> {
    CString::new(plain_name(name)?).map_err(|_| FsError::Unsafe)
}

fn last_error() -> FsError {
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        // O_NOFOLLOW on a symlink, or O_DIRECTORY on something else.
        Some(libc::ELOOP) | Some(libc::ENOTDIR) | Some(libc::EMLINK) => FsError::Unsafe,
        _ => e.into(),
    }
}

fn check(ret: libc::c_int) -> Result<libc::c_int, FsError> {
    if ret < 0 { Err(last_error()) } else { Ok(ret) }
}

fn fstat(fd: RawFd) -> Result<libc::stat, FsError> {
    // SAFETY: `st` is written by fstat before it is read.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstat(fd, &mut st) })?;
    Ok(st)
}

fn kind_of(mode: libc::mode_t) -> EntryKind {
    match mode & libc::S_IFMT {
        libc::S_IFREG => EntryKind::File,
        libc::S_IFDIR => EntryKind::Dir,
        _ => EntryKind::Other,
    }
}

fn lstat_at(dir: RawFd, name: &CStr) -> Result<libc::stat, FsError> {
    // SAFETY: as in `fstat`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) })?;
    Ok(st)
}

/// Fails unless `name` in `parent` is still the object `fd` has open. Unix
/// renames take names, so this narrows (on a development platform) the gap
/// Windows closes by renaming handles.
fn same_object(fd: RawFd, parent: RawFd, name: &CStr) -> Result<(), FsError> {
    let (open, named) = (fstat(fd)?, lstat_at(parent, name)?);
    if open.st_dev == named.st_dev && open.st_ino == named.st_ino {
        Ok(())
    } else {
        Err(FsError::Unsafe)
    }
}

fn rename_at(from: RawFd, a: &CStr, to: RawFd, b: &CStr) -> Result<(), FsError> {
    check(unsafe { libc::renameat(from, a.as_ptr(), to, b.as_ptr()) })?;
    Ok(())
}

/// Renames without ever replacing what is at the target ([`FsError::Exists`]).
fn rename_no_replace(from: RawFd, a: &CStr, to: RawFd, b: &CStr) -> Result<(), FsError> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let flags = libc::RENAME_NOREPLACE;
        check(unsafe { libc::renameat2(from, a.as_ptr(), to, b.as_ptr(), flags) })?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let flags = libc::RENAME_EXCL;
        check(unsafe { libc::renameatx_np(from, a.as_ptr(), to, b.as_ptr(), flags) })?;
        Ok(())
    }
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
    {
        // No atomic form here: check, then rename (development only).
        match lstat_at(to, b) {
            Err(FsError::NotFound) => {}
            Ok(_) => return Err(FsError::Exists),
            Err(e) => return Err(e),
        }
        rename_at(from, a, to, b)
    }
}

fn open_dir_fd(parent: RawFd, name: &CStr) -> Result<OwnedFd, FsError> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: a valid descriptor and a NUL-terminated name.
    let fd = check(unsafe { libc::openat(parent, name.as_ptr(), flags) })?;
    // SAFETY: openat returned a new descriptor we own.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

// The stat field types differ between Linux and macOS.
#[allow(clippy::useless_conversion)]
fn file_meta(st: &libc::stat) -> FileMeta {
    FileMeta {
        len: st.st_size as u64,
        mode: Some(u32::from(st.st_mode & 0o7777)),
        links: u64::from(st.st_nlink),
    }
}

/// Opens a plain file, refusing links and anything that isn't a regular file.
fn open_file(
    dir: &Dir,
    name: &str,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> Result<File, FsError> {
    let c = cname(name)?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: a valid descriptor and a NUL-terminated name.
    let fd = check(unsafe {
        libc::openat(dir.fd.as_raw_fd(), c.as_ptr(), flags, mode as libc::c_uint)
    })?;
    // SAFETY: openat returned a new descriptor we own.
    let file = unsafe { File::from_raw_fd(fd) };
    let st = fstat(file.as_raw_fd())?;
    if kind_of(st.st_mode) != EntryKind::File {
        return Err(FsError::Unsafe);
    }
    // O_NONBLOCK only kept a FIFO from blocking the open; clear it.
    check(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFL, 0) })?;
    Ok(file)
}

fn remove_at(dir: RawFd, name: &CStr) -> Result<(), FsError> {
    let st = lstat_at(dir, name)?;
    if kind_of(st.st_mode) == EntryKind::Dir {
        let child = open_dir_fd(dir, name)?;
        for entry in list_fd(child.as_raw_fd(), true)? {
            let c = CString::new(entry).map_err(|_| FsError::Unsafe)?;
            remove_at(child.as_raw_fd(), &c)?;
        }
        check(unsafe { libc::unlinkat(dir, name.as_ptr(), libc::AT_REMOVEDIR) })?;
    } else {
        check(unsafe { libc::unlinkat(dir, name.as_ptr(), 0) })?;
    }
    Ok(())
}

/// Every name in a folder. With `raw`, names that aren't UTF-8 are kept (for removal).
fn list_fd(fd: RawFd, raw: bool) -> Result<Vec<Vec<u8>>, FsError> {
    // fdopendir takes ownership of the descriptor it is given, so give it a copy.
    let dup = check(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) })?;
    // SAFETY: `dup` is a valid descriptor we own; on success the stream owns it.
    let stream = unsafe { libc::fdopendir(dup) };
    if stream.is_null() {
        let e = last_error();
        unsafe { libc::close(dup) };
        return Err(e);
    }
    // The copy shares its offset with `fd`, which may have been listed before.
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    loop {
        // SAFETY: errno is reset so the end can be told from an error.
        unsafe { *errno() = 0 };
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let code = unsafe { *errno() };
            unsafe { libc::closedir(stream) };
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code).into());
            }
            break;
        }
        // SAFETY: readdir returned a valid entry with a NUL-terminated name.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if raw || std::str::from_utf8(name).is_ok() {
            names.push(name.to_vec());
        }
    }
    Ok(names)
}

/// A folder's entries; with `strict`, a name that isn't valid UTF-8 is
/// [`FsError::Unsafe`] instead of being left out.
fn list_entries(dir: &Dir, strict: bool) -> Result<Vec<DirEntry>, FsError> {
    let fd = dir.fd.as_raw_fd();
    let mut out = Vec::new();
    for name in list_fd(fd, strict)? {
        let c = CString::new(name.clone()).map_err(|_| FsError::Unsafe)?;
        let kind = match lstat_at(fd, &c) {
            Ok(st) => kind_of(st.st_mode),
            // Removed since it was listed.
            Err(FsError::NotFound) => continue,
            Err(e) => return Err(e),
        };
        let name = String::from_utf8(name).map_err(|_| FsError::Unsafe)?;
        out.push(DirEntry { name, kind });
    }
    Ok(out)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn errno() -> *mut libc::c_int {
    unsafe { libc::__errno_location() }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
fn errno() -> *mut libc::c_int {
    unsafe { libc::__error() }
}

impl Fs for OsFs {
    type Dir = Dir;

    fn open_path(&self, path: &Path) -> Result<Dir, FsError> {
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return Err(FsError::Unsafe);
        }
        let root = CString::new("/").expect("no NUL");
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        let fd = check(unsafe { libc::open(root.as_ptr(), flags) })?;
        let mut dir = Dir {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            path: PathBuf::from("/"),
        };
        for component in components {
            let Component::Normal(name) = component else {
                return Err(FsError::Unsafe);
            };
            let name = std::str::from_utf8(name.as_bytes()).map_err(|_| FsError::Unsafe)?;
            dir = self.open_dir(&dir, name)?;
        }
        Ok(dir)
    }

    fn open_dir(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        let fd = open_dir_fd(parent.fd.as_raw_fd(), &cname(name)?)?;
        Ok(Dir {
            fd,
            path: parent.path.join(name),
        })
    }

    fn create_dir(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        let c = cname(name)?;
        check(unsafe { libc::mkdirat(parent.fd.as_raw_fd(), c.as_ptr(), 0o755) })?;
        self.open_dir(parent, name)
    }

    fn list(&self, dir: &Dir) -> Result<Vec<DirEntry>, FsError> {
        list_entries(dir, false)
    }

    fn list_strict(&self, dir: &Dir) -> Result<Vec<DirEntry>, FsError> {
        list_entries(dir, true)
    }

    fn open_dir_pinned(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        self.open_dir(parent, name)
    }

    fn open_dir_for_removal(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        self.open_dir(parent, name)
    }

    fn remove_leaf(&self, parent: &Dir, name: &str) -> Result<(), FsError> {
        let name = cname(name)?;
        // SAFETY: a valid descriptor and name. No AT_REMOVEDIR.
        check(unsafe { libc::unlinkat(parent.fd.as_raw_fd(), name.as_ptr(), 0) })?;
        Ok(())
    }

    fn create_dir_pinned(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        self.create_dir(parent, name)
    }

    fn rename_open_dir(
        &self,
        dir: &Dir,
        parent: &Dir,
        name: &str,
        to: &Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        let (a, b) = (cname(name)?, cname(to_name)?);
        same_object(dir.fd.as_raw_fd(), parent.fd.as_raw_fd(), &a)?;
        // Never replace: renameat would replace an empty folder.
        rename_no_replace(parent.fd.as_raw_fd(), &a, to.fd.as_raw_fd(), &b)
    }

    fn remove_open_dir(&self, dir: Dir, parent: &Dir, name: &str) -> Result<(), FsError> {
        let a = cname(name)?;
        // Something else at the name now is left alone.
        same_object(dir.fd.as_raw_fd(), parent.fd.as_raw_fd(), &a)?;
        drop(dir);
        remove_at(parent.fd.as_raw_fd(), &a)
    }

    fn remove_open_file(&self, file: File, parent: &Dir, name: &str) -> Result<(), FsError> {
        let a = cname(name)?;
        same_object(file.as_raw_fd(), parent.fd.as_raw_fd(), &a)?;
        drop(file);
        check(unsafe { libc::unlinkat(parent.fd.as_raw_fd(), a.as_ptr(), 0) })?;
        Ok(())
    }

    fn sync_file(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        let file = open_file(dir, name, libc::O_RDONLY, 0)?;
        check(unsafe { libc::fsync(file.as_raw_fd()) })?;
        check(unsafe { libc::fsync(dir.fd.as_raw_fd()) })?;
        Ok(())
    }

    fn open_read(&self, dir: &Dir, name: &str) -> Result<(File, FileMeta), FsError> {
        let file = open_file(dir, name, libc::O_RDONLY, 0)?;
        let meta = file_meta(&fstat(file.as_raw_fd())?);
        Ok((file, meta))
    }

    fn open_pinned(&self, dir: &Dir, name: &str) -> Result<(File, FileMeta), FsError> {
        self.open_read(dir, name)
    }

    fn create_new(&self, dir: &Dir, name: &str, executable: bool) -> Result<File, FsError> {
        let mode = if executable { 0o755 } else { 0o644 };
        let file = open_file(dir, name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, mode)?;
        // The umask may have cleared bits; set exactly what was asked for.
        check(unsafe { libc::fchmod(file.as_raw_fd(), mode) })?;
        Ok(file)
    }

    fn commit_file(
        &self,
        file: &File,
        parent: &Dir,
        name: &str,
        to: &Dir,
        to_name: &str,
    ) -> Result<Durability, FsError> {
        let (a, b) = (cname(name)?, cname(to_name)?);
        same_object(file.as_raw_fd(), parent.fd.as_raw_fd(), &a)?;
        rename_at(parent.fd.as_raw_fd(), &a, to.fd.as_raw_fd(), &b)?;
        if unsafe { libc::fsync(to.fd.as_raw_fd()) } < 0 {
            return Ok(Durability::Uncertain(
                io::Error::last_os_error().to_string(),
            ));
        }
        Ok(Durability::Durable)
    }

    fn open_lock_file(&self, dir: &Dir, name: &str) -> Result<File, FsError> {
        let file = open_file(dir, name, libc::O_RDWR | libc::O_CREAT, 0o644)?;
        // A hard link planted at a lock's name would lock someone else's file.
        if fstat(file.as_raw_fd())?.st_nlink != 1 {
            return Err(FsError::Unsafe);
        }
        Ok(file)
    }

    fn hard_link(
        &self,
        from: &Dir,
        from_name: &str,
        to: &Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        let (a, b) = (cname(from_name)?, cname(to_name)?);
        if kind_of(lstat_at(from.fd.as_raw_fd(), &a)?.st_mode) != EntryKind::File {
            return Err(FsError::Unsafe);
        }
        // Flags 0: a symlink at `from_name` is linked itself, never followed.
        check(unsafe {
            libc::linkat(
                from.fd.as_raw_fd(),
                a.as_ptr(),
                to.fd.as_raw_fd(),
                b.as_ptr(),
                0,
            )
        })?;
        Ok(())
    }

    fn rename(&self, from: &Dir, from_name: &str, to: &Dir, to_name: &str) -> Result<(), FsError> {
        let (a, b) = (cname(from_name)?, cname(to_name)?);
        check(unsafe {
            libc::renameat(
                from.fd.as_raw_fd(),
                a.as_ptr(),
                to.fd.as_raw_fd(),
                b.as_ptr(),
            )
        })?;
        Ok(())
    }

    fn remove(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        remove_at(dir.fd.as_raw_fd(), &cname(name)?)
    }

    fn remove_file(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        let c = cname(name)?;
        if kind_of(lstat_at(dir.fd.as_raw_fd(), &c)?.st_mode) != EntryKind::File {
            return Err(FsError::Unsafe);
        }
        check(unsafe { libc::unlinkat(dir.fd.as_raw_fd(), c.as_ptr(), 0) })?;
        Ok(())
    }

    fn remove_empty_dir(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        let c = cname(name)?;
        if kind_of(lstat_at(dir.fd.as_raw_fd(), &c)?.st_mode) != EntryKind::Dir {
            return Err(FsError::Unsafe);
        }
        check(unsafe { libc::unlinkat(dir.fd.as_raw_fd(), c.as_ptr(), libc::AT_REMOVEDIR) })?;
        Ok(())
    }

    fn sync_dir(&self, dir: &Dir) -> Result<(), FsError> {
        check(unsafe { libc::fsync(dir.fd.as_raw_fd()) })?;
        Ok(())
    }

    fn free_space(&self, dir: &Dir) -> Result<u64, FsError> {
        // SAFETY: written by fstatvfs before it is read.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        check(unsafe { libc::fstatvfs(dir.fd.as_raw_fd(), &mut st) })?;
        #[allow(clippy::unnecessary_cast)]
        Ok((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }

    fn volume_id(&self, dir: &Dir) -> Result<String, FsError> {
        let st = fstat(dir.fd.as_raw_fd())?;
        #[allow(clippy::unnecessary_cast)]
        Ok(format!("{:016x}", st.st_dev as u64))
    }

    fn path_of(&self, dir: &Dir) -> Result<PathBuf, FsError> {
        // Reached from `/` with no link followed and no `..`, so it is canonical.
        Ok(dir.path.clone())
    }

    fn file_in_use(&self, dir: &Dir, name: &str) -> Result<bool, FsError> {
        let st = lstat_at(dir.fd.as_raw_fd(), &cname(name)?)?;
        if kind_of(st.st_mode) != EntryKind::File {
            return Err(FsError::Unsafe);
        }
        // Unix has no unprivileged cross-user open-file query, and unlinking
        // an open file keeps its inode alive for existing readers. Running
        // builds are tracked through `RunningBuilds`.
        Ok(false)
    }

    fn dir_in_use(&self, _dir: &Dir) -> Result<bool, FsError> {
        Ok(false)
    }
}
