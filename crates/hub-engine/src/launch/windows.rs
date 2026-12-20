//! Starting a product on Windows (#13).
//!
//! - **`CreateProcessW` directly,** with the absolute path of the pinned
//!   executable as `lpApplicationName` (no search), the command line quoted
//!   by [`command_line`], the build's folder as `lpCurrentDirectory`, the
//!   hub's environment with `PATH` cleaned, and **no inherited handles**.
//! - **A job object of its own:** the process is created suspended, put in a
//!   new job, then resumed, so it can't start anything outside the job before
//!   it is in. No limit allows breaking away, so every process the product
//!   starts (an Unreal stub that starts the real game and exits, a crash
//!   reporter) is counted. The job doesn't kill them when the hub exits.
//! - **Running** means the job still has an active process. Waiting uses an
//!   I/O completion port with a timeout in case Windows drops the notification.

use std::ffi::{OsString, c_void};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_BAD_NETPATH, ERROR_DEV_NOT_EXIST, ERROR_INVALID_DRIVE, ERROR_NOT_READY, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_DEFAULT_ERROR_MODE, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW,
    TerminateProcess, WaitForSingleObject,
};

use super::{ExitCode, LaunchError, Plan, Process, command_line};

/// Completion key attached to a job object's I/O completion port.
const JOB_COMPLETION_KEY: usize = 1;
// TODO(#124): import this from windows-sys once Win32_System_SystemServices is enabled.
const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
const JOB_RECHECK_MS: u32 = 2_000;
/// `MAX_PATH`, counting the terminating NUL.
const MAX_PATH: usize = 260;

pub(super) fn is_missing_drive(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_INVALID_DRIVE | ERROR_NOT_READY | ERROR_BAD_NETPATH | ERROR_DEV_NOT_EXIST)
    )
}

fn wide_nul(s: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
    let w: Vec<u16> = s.encode_wide().collect();
    if w.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a NUL in a path",
        ));
    }
    Ok(w.into_iter().chain(Some(0)).collect())
}

/// `\\?\C:\…` as `C:\…`; any other `\\?\` or device form is `None`; a path
/// that is already plain comes back as it is.
pub(super) fn plain_form(path: &Path) -> Option<PathBuf> {
    let w: Vec<u16> = path.as_os_str().encode_wide().collect();
    let verbatim = b"\\\\?\\".map(u16::from);
    let device = b"\\\\.\\".map(u16::from);
    if w.starts_with(&verbatim) {
        let rest = &w[4..];
        let disk = rest.len() >= 2
            && rest[0] < 0x80
            && (rest[0] as u8).is_ascii_alphabetic()
            && rest[1] == u16::from(b':')
            && (rest.len() == 2 || rest[2] == u16::from(b'\\'));
        return disk.then(|| PathBuf::from(OsString::from_wide(rest)));
    }
    if w.starts_with(&device) {
        return None;
    }
    Some(path.to_owned())
}

/// The plain `C:\…` form `CreateProcessW` takes, within `MAX_PATH`: the
/// current directory of a process that isn't long-path aware can't be
/// longer. Win32 parsing drops a trailing dot or space from a name, so a
/// path with such a component anywhere (the Library's own folders included,
/// not only the build's, which ADR 0002 already checks) is refused: its plain
/// form could name another folder.
pub(super) fn spawnable(path: &Path, directory: bool) -> Result<PathBuf, LaunchError> {
    let trailing = path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .split('\\')
        .skip(1)
        .any(|s| s.ends_with(['.', ' ']));
    if trailing {
        return Err(LaunchError::Unsafe {
            path: path.to_owned(),
        });
    }
    let plain = plain_form(path)
        .filter(|p| {
            let w: Vec<u16> = p.as_os_str().encode_wide().take(3).collect();
            w.len() == 3 && w[1] == u16::from(b':') && w[2] == u16::from(b'\\')
        })
        .ok_or_else(|| LaunchError::Unsafe {
            path: path.to_owned(),
        })?;
    // A directory needs room for a trailing backslash as well.
    let limit = if directory {
        MAX_PATH - 2
    } else {
        MAX_PATH - 1
    };
    if plain.as_os_str().encode_wide().count() > limit {
        return Err(LaunchError::PathTooLong {
            path: path.to_owned(),
        });
    }
    Ok(plain)
}

/// The hub's environment with `PATH` replaced, as a sorted
/// `CREATE_UNICODE_ENVIRONMENT` block.
fn environment(path: Option<&OsString>) -> Vec<u16> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("PATH"))
        .collect();
    if let Some(path) = path {
        vars.push(("Path".into(), path.clone()));
    }
    let upper = |k: &OsString| k.to_string_lossy().to_uppercase();
    vars.sort_by_key(|(k, _)| upper(k));
    let mut block = Vec::new();
    for (k, v) in vars {
        let (k, v): (Vec<u16>, Vec<u16>) = (k.encode_wide().collect(), v.encode_wide().collect());
        if k.is_empty() || k.contains(&0) || v.contains(&0) {
            continue;
        }
        block.extend(k);
        block.push(u16::from(b'='));
        block.extend(v);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn completion_port() -> io::Result<OwnedHandle> {
    // SAFETY: INVALID_HANDLE_VALUE creates a new completion port.
    let iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) };
    if iocp.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateIoCompletionPort succeeded, so we own the handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(iocp as _) })
}

pub(super) fn spawn(plan: &Plan) -> io::Result<Box<dyn Process>> {
    let application = wide_nul(plan.program.as_os_str())?;
    let line = command_line(&plan.program.to_string_lossy(), &plan.arguments)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let mut line: Vec<u16> = line.encode_utf16().chain(Some(0)).collect();
    let directory = wide_nul(plan.working_directory.as_os_str())?;
    let environment = environment(plan.path.as_ref());

    // SAFETY: no attributes and no name: a new, unnamed job.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW succeeded, so we own the handle.
    let job = unsafe { OwnedHandle::from_raw_handle(job as _) };

    let iocp = completion_port()?;
    let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
        CompletionKey: JOB_COMPLETION_KEY as *mut c_void,
        CompletionPort: iocp.as_raw_handle() as HANDLE,
    };
    // SAFETY: both handles are valid and `port` is correctly sized. Associated
    // before any process joins the job to cover even short-lived processes.
    check(unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectAssociateCompletionPortInformation,
            (&raw const port).cast(),
            size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
        )
    })?;

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: every string is NUL-terminated and outlives the call; the
    // command line buffer is writable, as CreateProcessW requires; the
    // environment block is double-NUL-terminated UTF-16.
    check(unsafe {
        CreateProcessW(
            application.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_DEFAULT_ERROR_MODE,
            environment.as_ptr().cast(),
            directory.as_ptr(),
            &startup,
            &mut info,
        )
    })?;
    // SAFETY: CreateProcessW succeeded, so both handles are ours.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess as _) };
    let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread as _) };
    let raw = |h: &OwnedHandle| h.as_raw_handle() as HANDLE;

    let started = (|| {
        // SAFETY: both handles are open and ours.
        check(unsafe { AssignProcessToJobObject(raw(&job), raw(&process)) })?;
        // SAFETY: the suspended main thread's handle.
        if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if let Err(e) = started {
        // It never ran a single instruction of its own.
        // SAFETY: our process handle.
        unsafe { TerminateProcess(raw(&process), 1) };
        return Err(e);
    }
    Ok(Box::new(JobProcess {
        job,
        iocp,
        process,
        exit: None,
    }))
}

struct JobProcess {
    job: OwnedHandle,
    iocp: OwnedHandle,
    process: OwnedHandle,
    exit: Option<ExitCode>,
}

impl JobProcess {
    fn active(&self) -> io::Result<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: a buffer of exactly the size passed in.
        check(unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle() as HANDLE,
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        })?;
        Ok(info.ActiveProcesses)
    }

    fn exit_code(&self) -> io::Result<ExitCode> {
        let mut code = 0u32;
        // SAFETY: our process handle, which has exited.
        check(unsafe { GetExitCodeProcess(self.process.as_raw_handle() as HANDLE, &mut code) })?;
        Ok(ExitCode {
            code: Some(code as i32),
        })
    }
}

impl Process for JobProcess {
    fn wait(&mut self) -> io::Result<ExitCode> {
        let exit = match self.exit {
            Some(exit) => exit,
            None => {
                // SAFETY: our process handle.
                let waited = unsafe {
                    WaitForSingleObject(self.process.as_raw_handle() as HANDLE, INFINITE)
                };
                if waited != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
                let exit = self.exit_code()?;
                self.exit = Some(exit);
                exit
            }
        };
        wait_for_empty_job(&self.iocp, JOB_RECHECK_MS, || self.active())?;
        Ok(exit)
    }

    fn is_running(&mut self) -> io::Result<bool> {
        Ok(self.active()? > 0)
    }
}

// Windows doesn't guarantee delivery of ACTIVE_PROCESS_ZERO. Check the
// job count before sleeping and again on either a notification or a timeout.
fn wait_for_empty_job(
    iocp: &OwnedHandle,
    timeout_ms: u32,
    mut active: impl FnMut() -> io::Result<u32>,
) -> io::Result<()> {
    while active()? != 0 {
        loop {
            let mut msg = 0u32;
            let mut key = 0usize;
            let mut overlapped: *mut OVERLAPPED = null_mut();
            // SAFETY: `iocp` is our open completion port and all out-pointers
            // are valid for the call. `overlapped` carries a job event value
            // (not a memory pointer) and is never dereferenced.
            let ok = unsafe {
                GetQueuedCompletionStatus(
                    iocp.as_raw_handle() as HANDLE,
                    &mut msg,
                    &mut key,
                    &mut overlapped,
                    timeout_ms,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                if overlapped.is_null() && error.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                    break;
                }
                return Err(error);
            }
            if key == JOB_COMPLETION_KEY && msg == JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_rechecks_the_job_when_no_exit_message_arrives() {
        // No job is associated with this port, so every wait times out.
        let port = completion_port().unwrap();
        let mut counts = [1, 1, 0].into_iter();
        wait_for_empty_job(&port, 1, || Ok(counts.next().unwrap())).unwrap();
        assert_eq!(counts.len(), 0);
    }

    #[test]
    fn verbatim_disk_paths_become_plain() {
        let p = |s: &str| plain_form(Path::new(s));
        assert_eq!(
            p(r"\\?\C:\Program Files\x"),
            Some(r"C:\Program Files\x".into())
        );
        assert_eq!(p(r"\\?\C:"), Some(r"C:".into()));
        assert_eq!(p(r"C:\x"), Some(r"C:\x".into()));
        assert_eq!(p(r"\\?\UNC\server\share"), None);
        assert_eq!(p(r"\\?\Volume{0}\x"), None);
        assert_eq!(p(r"\\.\C:\x"), None);
    }

    #[test]
    fn spawnable_paths_are_plain_and_short_enough() {
        assert_eq!(
            spawnable(Path::new(r"\\?\C:\a\b.exe"), false).unwrap(),
            PathBuf::from(r"C:\a\b.exe")
        );
        let long = format!(r"\\?\C:\{}", "a".repeat(260));
        assert!(matches!(
            spawnable(Path::new(&long), true),
            Err(LaunchError::PathTooLong { .. })
        ));
        assert!(matches!(
            spawnable(Path::new(r"\\?\UNC\s\x"), false),
            Err(LaunchError::Unsafe { .. })
        ));
        for odd in [r"\\?\D:\Shared.\Library\a.exe", r"\\?\D:\Shared \a.exe"] {
            assert!(
                matches!(
                    spawnable(Path::new(odd), false),
                    Err(LaunchError::Unsafe { .. })
                ),
                "{odd}"
            );
        }
    }

    #[test]
    fn the_environment_block_replaces_path() {
        let block = environment(Some(&OsString::from(r"C:\Windows")));
        let text = String::from_utf16(&block).unwrap();
        assert!(text.ends_with("\0\0"));
        let paths: Vec<&str> = text
            .split('\0')
            .filter(|v| v.to_ascii_uppercase().starts_with("PATH="))
            .collect();
        assert_eq!(paths, [r"Path=C:\Windows"]);
    }
}
