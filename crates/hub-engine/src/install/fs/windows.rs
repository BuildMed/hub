//! [`OsFs`] on Windows, as ADR 0004's "Safe path handling" sets out:
//!
//! - the volume root is opened by name; every component below it is opened
//!   with `NtCreateFile` relative to its parent's handle, one name at a time,
//!   with `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT`, and refused if the
//!   handle turns out to be a reparse point;
//! - links, renames and deletions act on a handle and name their target by a
//!   folder handle and one name (`FileLinkInformation`, `FileRenameInfoEx`,
//!   `FileDispositionInfoEx` with POSIX semantics);
//! - every handle shares read, write and delete, except: files opened to
//!   read their bytes don't share write; pinned folders and files, new files
//!   and lock files don't share delete, so nobody can rename, delete or
//!   replace them while the engine holds them;
//! - only NTFS volumes are used (ADR 0004, "Drives").

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_LINK_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, FileFsFullSizeInformation,
    FileLinkInformation, FileProcessIdsUsingFileInformation, FileRenameInformation,
    FileRenameInformationEx, NtCreateFile, NtQueryInformationFile, NtQueryVolumeInformationFile,
    NtSetInformationFile,
};
use windows_sys::Wdk::System::SystemServices::FILE_FS_FULL_SIZE_INFORMATION;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED,
    ERROR_SHARING_VIOLATION, GetLastError, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS,
    OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW,
    STATUS_DELETE_PENDING, STATUS_FILE_IS_A_DIRECTORY, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NOT_A_DIRECTORY,
    STATUS_NOT_SUPPORTED, STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_SHARING_VIOLATION,
    STATUS_STOPPED_ON_SYMLINK, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_RENAME_INFO_0, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FileDispositionInfo,
    FileDispositionInfoEx, FileFullDirectoryInfo, FileFullDirectoryRestartInfo, FileIdInfo,
    FlushFileBuffers, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, OPEN_EXISTING, QueryDosDeviceW,
    SYNCHRONIZE, SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{DirEntry, Durability, EntryKind, FileMeta, Fs, FsError, OsFs, plain_name};

/// `FILE_RENAME_FLAG_*` (ntifs.h), here to avoid another windows-sys feature.
const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x1;
const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x2;

/// `FILE_PROCESS_IDS_USING_FILE_INFORMATION` (ntifs.h), here because
/// `windows-sys` defines the info class constant without the struct.
#[repr(C)]
struct FileProcessIdsUsingFileInformationBuf {
    number_of_process_ids_in_list: u32,
    process_id_list: [usize; 1],
}

pub(super) fn is_in_use(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    )
}

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const DIR_ACCESS: u32 = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

/// An open folder handle.
#[derive(Debug)]
pub struct Dir {
    handle: OwnedHandle,
}

impl AsRawHandle for Dir {
    fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
        self.handle.as_raw_handle()
    }
}

impl Dir {
    /// The per-user known folder itself may be redirected (ADR 0004).
    /// Only the shell-resolved boundary is followed, never a child.
    pub(crate) fn open_resolved_pinned(path: &Path) -> Result<Self, FsError> {
        use std::os::windows::fs::OpenOptionsExt;

        let file = File::options()
            .access_mode(DIR_ACCESS)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        Ok(Self {
            handle: checked(file.into(), true)?.0,
        })
    }

    /// Read the security descriptor without asking for FILE_TRAVERSE:
    /// setup grants Users only FILE_GENERIC_READ on the trust folder.
    pub(crate) fn open_read_dir_pinned(&self, name: &str, create: bool) -> Result<Self, FsError> {
        pin_dir(
            self,
            name,
            FILE_GENERIC_READ,
            if create { FILE_OPEN_IF } else { FILE_OPEN },
        )
    }

    /// Delete only a plain, unshared file. Recheck the entry by handle in
    /// case it changed since enumeration. Never descend into a replacement.
    pub(crate) fn remove_single_file(&self, name: &str) -> Result<(), FsError> {
        let (file, meta) = open_file(self, name, DELETE | FILE_READ_ATTRIBUTES, 0, FILE_OPEN)?;
        if meta.links != 1 {
            return Err(FsError::Unsafe);
        }
        dispose(file.as_raw_handle())
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle() as HANDLE
    }
}

fn wide(name: &str) -> Result<Vec<u16>, FsError> {
    let w: Vec<u16> = plain_name(name)?.encode_utf16().collect();
    // UNICODE_STRING lengths are u16 byte counts.
    if w.len() > 32_000 {
        return Err(FsError::Unsafe);
    }
    Ok(w)
}

fn status_error(status: NTSTATUS) -> FsError {
    match status {
        STATUS_SHARING_VIOLATION | STATUS_DELETE_PENDING => FsError::InUse,
        STATUS_REPARSE_POINT_ENCOUNTERED
        | STATUS_STOPPED_ON_SYMLINK
        | STATUS_NOT_A_DIRECTORY
        | STATUS_FILE_IS_A_DIRECTORY => FsError::Unsafe,
        // SAFETY: a pure lookup.
        _ => io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32).into(),
    }
}

fn last_error() -> FsError {
    io::Error::last_os_error().into()
}

/// Opens `name` relative to `parent` without following any reparse point.
fn nt_open(
    parent: HANDLE,
    name: &[u16],
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
) -> Result<OwnedHandle, FsError> {
    let bytes = (name.len() * 2) as u16;
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_ptr() as *mut u16,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle: HANDLE = null_mut();
    let mut iosb = IO_STATUS_BLOCK::default();
    // SAFETY: every pointer is valid for the call; the name outlives it.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut iosb,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(status_error(status));
    }
    // SAFETY: NtCreateFile succeeded, so `handle` is a new handle we own.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle as _) })
}

/// Whether any open handle or mapped image/data section other than `handle`
/// itself currently references the file or folder `handle` points to, across
/// all processes, Windows users and sessions (#69).
///
/// The [WDK] reserves class 47 for system use and does not specify which
/// opens it excludes.
/// For the observed NTFS behaviour see the Windows test
/// `query_excludes_only_its_own_open` in tests/install.rs.
///
/// [WDK]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ne-wdm-_file_information_class
fn handle_in_use(handle: HANDLE) -> Result<bool, FsError> {
    let mut out = FileProcessIdsUsingFileInformationBuf {
        number_of_process_ids_in_list: 0,
        process_id_list: [0],
    };
    let mut iosb = IO_STATUS_BLOCK::default();
    // SAFETY: `handle` is open and `out` is a properly aligned
    // `FILE_PROCESS_IDS_USING_FILE_INFORMATION` with room for one PID.
    let status = unsafe {
        NtQueryInformationFile(
            handle,
            &mut iosb,
            (&raw mut out).cast(),
            size_of::<FileProcessIdsUsingFileInformationBuf>() as u32,
            FileProcessIdsUsingFileInformation,
        )
    };
    match status {
        s if s >= 0 => Ok(out.number_of_process_ids_in_list > 0),
        // The buffer holds one PID, so a length mismatch or overflow means
        // more than one process currently uses the file or folder.
        STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_OVERFLOW => Ok(true),
        s => Err(status_error(s)),
    }
}

fn info(handle: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, FsError> {
    // SAFETY: plain data, filled in by the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(last_error());
    }
    Ok(info)
}

fn is_reparse(info: &BY_HANDLE_FILE_INFORMATION) -> bool {
    info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Refuses a handle that is a reparse point, or isn't the kind expected.
fn checked(
    handle: OwnedHandle,
    dir: bool,
) -> Result<(OwnedHandle, BY_HANDLE_FILE_INFORMATION), FsError> {
    let i = info(handle.as_raw_handle() as HANDLE)?;
    let is_dir = i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if is_reparse(&i) || is_dir != dir {
        return Err(FsError::Unsafe);
    }
    Ok((handle, i))
}

fn open_file(
    dir: &Dir,
    name: &str,
    access: u32,
    share: u32,
    disposition: u32,
) -> Result<(File, FileMeta), FsError> {
    let handle = nt_open(
        dir.raw(),
        &wide(name)?,
        access,
        share,
        disposition,
        FILE_NON_DIRECTORY_FILE,
    )?;
    let (handle, i) = checked(handle, false)?;
    let meta = FileMeta {
        len: (u64::from(i.nFileSizeHigh) << 32) | u64::from(i.nFileSizeLow),
        mode: None,
        links: u64::from(i.nNumberOfLinks),
    };
    // SAFETY: we own the handle and hand it to the File.
    Ok((
        unsafe { File::from_raw_handle(handle.into_raw_handle()) },
        meta,
    ))
}

/// Sets a variable-length `FILE_*_INFORMATION` that ends in a name: a fixed
/// head, `FileNameLength` in bytes, then the name.
fn with_name_buffer<T>(head: T, name_offset: usize, len_offset: usize, name: &[u16]) -> Vec<u64> {
    let total = name_offset + name.len() * 2;
    let mut buf = vec![0u64; total.div_ceil(8).max(size_of::<T>().div_ceil(8))];
    let base = buf.as_mut_ptr() as *mut u8;
    // SAFETY: the buffer is 8-byte aligned and large enough for the head and
    // the name; the length field is a u32 inside the head.
    unsafe {
        std::ptr::write(base as *mut T, head);
        std::ptr::write(base.add(len_offset) as *mut u32, (name.len() * 2) as u32);
        std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(name_offset) as *mut u16, name.len());
    }
    buf
}

enum RenameError {
    Unsupported,
    Fs(FsError),
}

impl From<RenameError> for FsError {
    fn from(e: RenameError) -> Self {
        match e {
            RenameError::Unsupported => {
                FsError::Io(io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED as i32))
            }
            RenameError::Fs(e) => e,
        }
    }
}

/// Renames the open `handle` to `name` in the folder `root`. `flags` is the
/// `FILE_RENAME_INFORMATION` union: `ReplaceIfExists` for
/// `FileRenameInformation`, `FILE_RENAME_FLAG_*` for `FileRenameInformationEx`.
fn set_rename(
    handle: HANDLE,
    class: i32,
    flags: u32,
    root: HANDLE,
    name: &[u16],
) -> Result<(), RenameError> {
    let head = FILE_RENAME_INFO {
        Anonymous: FILE_RENAME_INFO_0 { Flags: flags },
        RootDirectory: root,
        ..Default::default()
    };
    let buf = with_name_buffer(
        head,
        offset_of!(FILE_RENAME_INFO, FileName),
        offset_of!(FILE_RENAME_INFO, FileNameLength),
        name,
    );
    // Never less than the whole structure: NtSetInformationFile refuses a
    // shorter length (STATUS_INFO_LENGTH_MISMATCH), as for a one-letter name.
    let len = (offset_of!(FILE_RENAME_INFO, FileName) + name.len() * 2)
        .max(size_of::<FILE_RENAME_INFO>());
    let mut iosb = IO_STATUS_BLOCK::default();
    // SAFETY: a valid handle and a buffer holding a whole FILE_RENAME_INFORMATION.
    let status = unsafe {
        NtSetInformationFile(
            handle,
            &mut iosb,
            buf.as_ptr() as *const c_void,
            len as u32,
            class,
        )
    };
    match status {
        s if s >= 0 => Ok(()),
        STATUS_INVALID_PARAMETER | STATUS_NOT_SUPPORTED | STATUS_INVALID_INFO_CLASS
            if class == FileRenameInformationEx =>
        {
            Err(RenameError::Unsupported)
        }
        s => Err(RenameError::Fs(status_error(s))),
    }
}

/// Marks an open handle for deletion; the name goes when the handle closes.
fn dispose(handle: HANDLE) -> Result<(), FsError> {
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: a valid handle and a correctly sized structure.
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            &ex as *const _ as *const c_void,
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let code = unsafe { GetLastError() };
    if code != ERROR_INVALID_PARAMETER && code != ERROR_NOT_SUPPORTED {
        return Err(io::Error::from_raw_os_error(code as i32).into());
    }
    // A file system without POSIX deletion.
    let plain = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            &plain as *const _ as *const c_void,
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 { Err(last_error()) } else { Ok(()) }
}

/// Removes `name` in `parent` and, for a real folder, everything in it.
fn remove_at(parent: HANDLE, name: &[u16]) -> Result<(), FsError> {
    let handle = match nt_open(
        parent,
        name,
        DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
        SHARE_ALL,
        FILE_OPEN,
        FILE_DIRECTORY_FILE,
    ) {
        Ok(h) => h,
        // A file, or a file symlink.
        Err(FsError::Unsafe) => nt_open(
            parent,
            name,
            DELETE | FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?,
        Err(e) => return Err(e),
    };
    let raw = handle.as_raw_handle() as HANDLE;
    let i = info(raw)?;
    // A junction or other reparse point is removed itself, never entered.
    if i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 && !is_reparse(&i) {
        for child in list_raw(raw)? {
            remove_at(raw, &child.0)?;
        }
    }
    dispose(raw)
}

/// Every entry of a folder: its UTF-16 name and attributes.
fn list_raw(handle: HANDLE) -> Result<Vec<(Vec<u16>, u32)>, FsError> {
    let mut out = Vec::new();
    let mut buf = vec![0u64; 64 * 1024 / 8];
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is valid, 8-byte aligned and its size is given.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                class,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * 8) as u32,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_FILES {
                return Ok(out);
            }
            return Err(io::Error::from_raw_os_error(code as i32).into());
        }
        class = FileFullDirectoryInfo;
        let base = buf.as_ptr() as *const u8;
        let mut offset = 0usize;
        loop {
            // SAFETY: the system wrote a chain of entries inside the buffer.
            let entry = unsafe { &*(base.add(offset) as *const FILE_FULL_DIR_INFO) };
            let name_ptr = unsafe { base.add(offset + offset_of!(FILE_FULL_DIR_INFO, FileName)) }
                as *const u16;
            let len = entry.FileNameLength as usize / 2;
            let name = unsafe { std::slice::from_raw_parts(name_ptr, len) }.to_vec();
            let dots = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dots {
                out.push((name, entry.FileAttributes));
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            offset += entry.NextEntryOffset as usize;
        }
    }
}

/// A folder's entries; with `strict`, a name that isn't valid UTF-16 is
/// [`FsError::Unsafe`] instead of being left out.
fn list_entries(dir: &Dir, strict: bool) -> Result<Vec<DirEntry>, FsError> {
    let mut out = Vec::new();
    for (name, attributes) in list_raw(dir.raw())? {
        let name = match String::from_utf16(&name) {
            Ok(name) => name,
            Err(_) if strict => return Err(FsError::Unsafe),
            Err(_) => continue,
        };
        let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            EntryKind::Other
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        out.push(DirEntry { name, kind });
    }
    Ok(out)
}

/// Only NTFS: hard links, POSIX renames and deletion, and the ACLs ADR 0004
/// relies on are NTFS's. Asked of the volume through the root's handle.
fn check_ntfs(root: HANDLE) -> Result<(), FsError> {
    let mut name = [0u16; 64];
    // SAFETY: a valid handle; every output but the name buffer is skipped.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            root,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    require_ntfs(String::from_utf16_lossy(&name[..end]))
}

/// The decision [`check_ntfs`] makes on a volume's file system name.
fn require_ntfs(name: String) -> Result<(), FsError> {
    if name == "NTFS" {
        Ok(())
    } else {
        Err(FsError::Unsupported(name))
    }
}

/// Deletes an open folder's contents relative to its handle, then the folder
/// itself through the handle (which must have `DELETE` access).
fn remove_by_handle(handle: HANDLE) -> Result<(), FsError> {
    for child in list_raw(handle)? {
        remove_at(handle, &child.0)?;
    }
    dispose(handle)
}

/// Renames an open handle to `name` in `root`, replacing a file there (POSIX
/// semantics where the file system has them), and flushes it.
fn commit_handle(handle: HANDLE, root: HANDLE, name: &[u16]) -> Result<Durability, FsError> {
    let flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
    match set_rename(handle, FileRenameInformationEx, flags, root, name) {
        Ok(()) => {}
        // A file system without POSIX renames.
        Err(RenameError::Unsupported) => set_rename(handle, FileRenameInformation, 1, root, name)?,
        Err(RenameError::Fs(e)) => return Err(e),
    }
    // Flushing a file commits NTFS's log, the rename included. The rename
    // has happened whatever this returns, so a failure is reported apart.
    // SAFETY: a valid handle with write access.
    if unsafe { FlushFileBuffers(handle) } == 0 {
        return Ok(Durability::Uncertain(
            io::Error::last_os_error().to_string(),
        ));
    }
    Ok(Durability::Durable)
}

/// Only local disk volumes: not a network share, a `subst` drive or a RAM
/// disk, whose roots aren't a volume's root (ADR 0004, "Custom install folder").
fn check_drive(letter: u8) -> Result<(), FsError> {
    let device: Vec<u16> = OsString::from(format!("{}:", letter as char))
        .encode_wide()
        .chain([0])
        .collect();
    let mut target = vec![0u16; 1024];
    // SAFETY: a NUL-terminated name and a buffer of the given length.
    let n = unsafe { QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    if n == 0 {
        return Err(last_error());
    }
    let first = target.iter().position(|&c| c == 0).unwrap_or(0);
    let target = String::from_utf16_lossy(&target[..first]);
    // Exactly a volume (`\Device\HarddiskVolume<n>`), not a folder on one.
    let volume = target.strip_prefix(r"\Device\HarddiskVolume");
    if volume.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        Ok(())
    } else {
        Err(FsError::Unsafe)
    }
}

/// Deny other renames while pinned. Request DELETE when the caller will
/// rename or delete the directory through this handle.
fn pin_dir(parent: &Dir, name: &str, access: u32, disposition: u32) -> Result<Dir, FsError> {
    let handle = nt_open(
        parent.raw(),
        &wide(name)?,
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        disposition,
        FILE_DIRECTORY_FILE,
    )?;
    Ok(Dir {
        handle: checked(handle, true)?.0,
    })
}

impl Fs for OsFs {
    type Dir = Dir;

    fn open_path(&self, path: &Path) -> Result<Dir, FsError> {
        let mut components = path.components();
        let letter = match components.next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d.to_ascii_uppercase(),
                _ => return Err(FsError::Unsafe),
            },
            _ => return Err(FsError::Unsafe),
        };
        if components.next() != Some(Component::RootDir) {
            return Err(FsError::Unsafe);
        }
        check_drive(letter)?;
        let root: Vec<u16> = OsString::from(format!(r"\\?\{}:\", letter as char))
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: a NUL-terminated path; the result is checked below.
        let handle = unsafe {
            CreateFileW(
                root.as_ptr(),
                DIR_ACCESS,
                SHARE_ALL,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        // SAFETY: a new handle we own.
        let (handle, _) = checked(unsafe { OwnedHandle::from_raw_handle(handle as _) }, true)?;
        check_ntfs(handle.as_raw_handle() as HANDLE)?;
        let mut dir = Dir { handle };
        for component in components {
            let Component::Normal(name) = component else {
                return Err(FsError::Unsafe);
            };
            let name = name.to_str().ok_or(FsError::Unsafe)?;
            dir = self.open_dir(&dir, name)?;
        }
        Ok(dir)
    }

    fn open_dir(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        let handle = nt_open(
            parent.raw(),
            &wide(name)?,
            DIR_ACCESS,
            SHARE_ALL,
            FILE_OPEN,
            FILE_DIRECTORY_FILE,
        )?;
        Ok(Dir {
            handle: checked(handle, true)?.0,
        })
    }

    fn create_dir(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        let handle = nt_open(
            parent.raw(),
            &wide(name)?,
            DIR_ACCESS,
            SHARE_ALL,
            FILE_CREATE,
            FILE_DIRECTORY_FILE,
        )?;
        Ok(Dir {
            handle: checked(handle, true)?.0,
        })
    }

    fn list(&self, dir: &Dir) -> Result<Vec<DirEntry>, FsError> {
        list_entries(dir, false)
    }

    fn list_strict(&self, dir: &Dir) -> Result<Vec<DirEntry>, FsError> {
        list_entries(dir, true)
    }

    fn open_dir_pinned(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        pin_dir(parent, name, DIR_ACCESS, FILE_OPEN)
    }

    fn open_dir_for_removal(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        pin_dir(parent, name, DIR_ACCESS | DELETE, FILE_OPEN)
    }

    fn remove_leaf(&self, parent: &Dir, name: &str) -> Result<(), FsError> {
        let handle = nt_open(
            parent.raw(),
            &wide(name)?,
            DELETE | FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            0,
        )?;
        let raw = handle.as_raw_handle() as HANDLE;
        let i = info(raw)?;
        if i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 && !is_reparse(&i) {
            return Err(FsError::Unsafe);
        }
        dispose(raw)
    }

    fn create_dir_pinned(&self, parent: &Dir, name: &str) -> Result<Dir, FsError> {
        pin_dir(parent, name, DIR_ACCESS | DELETE, FILE_CREATE)
    }

    fn rename_open_dir(
        &self,
        dir: &Dir,
        _parent: &Dir,
        _name: &str,
        to: &Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        let target = wide(to_name)?;
        let i = info(dir.raw())?;
        if is_reparse(&i) || i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(FsError::Unsafe);
        }
        // POSIX renames are for files: a plain rename that doesn't replace.
        set_rename(dir.raw(), FileRenameInformation, 0, to.raw(), &target)?;
        Ok(())
    }

    fn remove_open_dir(&self, dir: Dir, _parent: &Dir, _name: &str) -> Result<(), FsError> {
        let i = info(dir.raw())?;
        if is_reparse(&i) || i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(FsError::Unsafe);
        }
        remove_by_handle(dir.raw())
        // The folder goes when `dir` closes here.
    }

    fn remove_open_file(&self, file: File, _parent: &Dir, _name: &str) -> Result<(), FsError> {
        dispose(file.as_raw_handle() as HANDLE)
    }

    fn sync_file(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        // FlushFileBuffers needs write access; sharing everything, so readers
        // and a running product aren't disturbed.
        let (file, _) = open_file(
            dir,
            name,
            FILE_GENERIC_READ | FILE_WRITE_DATA,
            SHARE_ALL,
            FILE_OPEN,
        )?;
        // SAFETY: a valid handle with write access.
        if unsafe { FlushFileBuffers(file.as_raw_handle() as HANDLE) } == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    fn open_read(&self, dir: &Dir, name: &str) -> Result<(File, FileMeta), FsError> {
        open_file(
            dir,
            name,
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_OPEN,
        )
    }

    fn open_pinned(&self, dir: &Dir, name: &str) -> Result<(File, FileMeta), FsError> {
        // Sharing read (which covers execute) only: CreateProcess can still
        // map the image, but nobody can open it to write, rename or delete.
        open_file(dir, name, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_OPEN)
    }

    fn create_new(&self, dir: &Dir, name: &str, _executable: bool) -> Result<File, FsError> {
        // DELETE so `commit_file` can rename it by this handle. Sharing read
        // only: nobody else can write, rename or delete it while it is open.
        let access = FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE;
        Ok(open_file(dir, name, access, FILE_SHARE_READ, FILE_CREATE)?.0)
    }

    fn commit_file(
        &self,
        file: &File,
        _parent: &Dir,
        _name: &str,
        to: &Dir,
        to_name: &str,
    ) -> Result<Durability, FsError> {
        let target = wide(to_name)?;
        let raw = file.as_raw_handle() as HANDLE;
        let i = info(raw)?;
        if is_reparse(&i) || i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(FsError::Unsafe);
        }
        commit_handle(raw, to.raw(), &target)
    }

    fn open_lock_file(&self, dir: &Dir, name: &str) -> Result<File, FsError> {
        let access = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
        // No FILE_SHARE_DELETE: while any hub has the lock file open, nobody
        // can rename it away and lock a replacement at its name.
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let (file, meta) = open_file(dir, name, access, share, FILE_OPEN_IF)?;
        // A hard link planted at a lock's name would lock someone else's file.
        if meta.links != 1 {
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
        let source = nt_open(
            from.raw(),
            &wide(from_name)?,
            FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?;
        let (source, _) = checked(source, false)?;
        let head = FILE_LINK_INFORMATION {
            RootDirectory: to.raw(),
            ..Default::default()
        };
        let buf = with_name_buffer(
            head,
            offset_of!(FILE_LINK_INFORMATION, FileName),
            offset_of!(FILE_LINK_INFORMATION, FileNameLength),
            &wide(to_name)?,
        );
        // Never less than the whole structure (see `set_rename`).
        let len = (offset_of!(FILE_LINK_INFORMATION, FileName)
            + to_name.encode_utf16().count() * 2)
            .max(size_of::<FILE_LINK_INFORMATION>());
        let mut iosb = IO_STATUS_BLOCK::default();
        // SAFETY: a valid handle and a buffer holding a whole FILE_LINK_INFORMATION.
        let status = unsafe {
            NtSetInformationFile(
                source.as_raw_handle() as HANDLE,
                &mut iosb,
                buf.as_ptr() as *const c_void,
                len as u32,
                FileLinkInformation,
            )
        };
        if status < 0 {
            Err(status_error(status))
        } else {
            Ok(())
        }
    }

    fn rename(&self, from: &Dir, from_name: &str, to: &Dir, to_name: &str) -> Result<(), FsError> {
        let name = wide(from_name)?;
        // Write access too, so a renamed file can be flushed; folders take it
        // as "add file", which the Library's ACLs give.
        let access = DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA;
        let handle = nt_open(from.raw(), &name, access, SHARE_ALL, FILE_OPEN, 0)?;
        let raw = handle.as_raw_handle() as HANDLE;
        let i = info(raw)?;
        if is_reparse(&i) {
            return Err(FsError::Unsafe);
        }
        let target = wide(to_name)?;
        let is_dir = i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_dir {
            // A folder's target never exists here, and POSIX renames are for
            // files: a plain rename that doesn't replace.
            set_rename(raw, FileRenameInformation, 0, to.raw(), &target)?;
        } else {
            // Replace even while a reader has the old file open.
            let flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
            match set_rename(raw, FileRenameInformationEx, flags, to.raw(), &target) {
                Ok(()) => {}
                // A file system without POSIX renames.
                Err(RenameError::Unsupported) => {
                    set_rename(raw, FileRenameInformation, 1, to.raw(), &target)?
                }
                Err(RenameError::Fs(e)) => return Err(e),
            }
        }
        // Flushing a file commits NTFS's log, the rename included. The rename
        // has happened whatever this returns, so a failure isn't reported.
        if !is_dir {
            unsafe { FlushFileBuffers(raw) };
        }
        Ok(())
    }

    fn remove(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        remove_at(dir.raw(), &wide(name)?)
    }

    fn remove_file(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        let handle = nt_open(
            dir.raw(),
            &wide(name)?,
            DELETE | FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?;
        let (handle, _) = checked(handle, false)?;
        dispose(handle.as_raw_handle() as HANDLE)
    }

    fn remove_empty_dir(&self, dir: &Dir, name: &str) -> Result<(), FsError> {
        let handle = nt_open(
            dir.raw(),
            &wide(name)?,
            DELETE | FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            FILE_DIRECTORY_FILE,
        )?;
        let (handle, _) = checked(handle, true)?;
        dispose(handle.as_raw_handle() as HANDLE)
    }

    fn sync_dir(&self, _dir: &Dir) -> Result<(), FsError> {
        Ok(())
    }

    fn free_space(&self, dir: &Dir) -> Result<u64, FsError> {
        let mut out = FILE_FS_FULL_SIZE_INFORMATION::default();
        let mut iosb = IO_STATUS_BLOCK::default();
        // SAFETY: a valid handle and a correctly sized structure.
        let status = unsafe {
            NtQueryVolumeInformationFile(
                dir.raw(),
                &mut iosb,
                &mut out as *mut _ as *mut c_void,
                size_of::<FILE_FS_FULL_SIZE_INFORMATION>() as u32,
                FileFsFullSizeInformation,
            )
        };
        if status < 0 {
            return Err(status_error(status));
        }
        let unit = u64::from(out.SectorsPerAllocationUnit) * u64::from(out.BytesPerSector);
        Ok((out.CallerAvailableAllocationUnits.max(0) as u64).saturating_mul(unit))
    }

    fn volume_id(&self, dir: &Dir) -> Result<String, FsError> {
        // SAFETY: plain data, filled in by the call.
        let mut id: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.raw(),
                FileIdInfo,
                &mut id as *mut _ as *mut c_void,
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(format!("{:016x}", id.VolumeSerialNumber))
    }

    fn path_of(&self, dir: &Dir) -> Result<PathBuf, FsError> {
        let mut buf = vec![0u16; 512];
        loop {
            // SAFETY: a valid handle and a buffer of the given length.
            let n = unsafe {
                GetFinalPathNameByHandleW(
                    dir.raw(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
                )
            } as usize;
            if n == 0 {
                return Err(last_error());
            }
            if n < buf.len() {
                return Ok(PathBuf::from(OsString::from_wide(&buf[..n])));
            }
            buf.resize(n + 1, 0);
        }
    }

    fn file_in_use(&self, dir: &Dir, name: &str) -> Result<bool, FsError> {
        let handle = nt_open(
            dir.raw(),
            &wide(name)?,
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?;
        let (handle, _) = checked(handle, false)?;
        handle_in_use(handle.as_raw_handle() as HANDLE)
    }

    fn dir_in_use(&self, dir: &Dir) -> Result<bool, FsError> {
        handle_in_use(dir.raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_errors_are_in_use_but_permission_errors_are_not() {
        for status in [STATUS_SHARING_VIOLATION, STATUS_DELETE_PENDING] {
            assert!(matches!(status_error(status), FsError::InUse));
        }
        for code in [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION] {
            let err = io::Error::from_raw_os_error(code as i32);
            assert!(matches!(FsError::from(err), FsError::InUse));
        }
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(matches!(FsError::from(denied), FsError::Io(_)));
    }

    #[test]
    fn only_ntfs_passes() {
        assert!(require_ntfs("NTFS".into()).is_ok());
        for other in ["ReFS", "exFAT", "FAT32", "FAT", "ntfs", ""] {
            assert!(
                matches!(require_ntfs(other.into()), Err(FsError::Unsupported(n)) if n == other),
                "{other}"
            );
        }
    }
}
