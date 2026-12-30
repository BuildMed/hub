//! Starting a product on Windows (#13).
//!
//! - **`CreateProcessW` directly,** with the absolute path of the pinned
//!   executable as `lpApplicationName` (no search), the command line quoted
//!   by [`command_line`], the build's folder as `lpCurrentDirectory`, the
//!   hub's environment with `PATH` cleaned, and **no inherited handles**. A
//!   product with the launch check inherits exactly three, named in a handle
//!   list: its two pipe ends and the null device.
//! - **A job object of its own:** the process is created suspended, put in a
//!   new job, then resumed, so it can't start anything outside the job before
//!   it is in. No limit allows breaking away, so every process the product
//!   starts (an Unreal stub that starts the real game and exits, a crash
//!   reporter) is counted. The job doesn't kill them when the hub exits.
//! - **Running** means the job still has an active process. Waiting uses an
//!   I/O completion port with a timeout in case Windows drops the notification.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_BAD_NETPATH, ERROR_DEV_NOT_EXIST, ERROR_INVALID_DRIVE, ERROR_NOT_READY, HANDLE,
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_DEFAULT_ERROR_MODE, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::pass::Pipes;
use super::{ExitCode, LaunchError, Plan, Process, Started, command_line, starting_a_process};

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

fn set_inheritable(handle: &impl AsRawHandle, on: bool) -> io::Result<()> {
    let flag = if on { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: an open handle of ours.
    check(unsafe {
        SetHandleInformation(handle.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, flag)
    })
}

/// The product's ends of the launch check's pipes, and the null device: all it
/// inherits.
struct Inherited {
    input: OwnedHandle,
    output: OwnedHandle,
    error: OwnedHandle,
}

impl Inherited {
    /// Its handles can be inherited from here until it is dropped, so the
    /// caller holds [`starting_a_process`] for as long.
    fn new() -> io::Result<(Self, Pipes)> {
        let (their_input, input) = io::pipe()?;
        let (output, their_output) = io::pipe()?;
        let ours = Pipes { output, input };
        let theirs = Self {
            input: their_input.into(),
            output: their_output.into(),
            error: File::options().write(true).open("NUL")?.into(),
        };
        // The standard library doesn't say which it makes them.
        set_inheritable(&ours.input, false)?;
        set_inheritable(&ours.output, false)?;
        for handle in [&theirs.input, &theirs.output, &theirs.error] {
            set_inheritable(handle, true)?;
        }
        Ok((theirs, ours))
    }

    fn handles(&self) -> [HANDLE; 3] {
        [&self.input, &self.output, &self.error].map(|h| h.as_raw_handle() as HANDLE)
    }
}

/// An attribute list that lets a process inherit the handles it names and no
/// others.
struct HandleList<'a> {
    // Pointer-aligned, as the opaque list needs.
    list: Vec<usize>,
    // Windows reads them until the list is deleted.
    _handles: &'a [HANDLE; 3],
}

impl<'a> HandleList<'a> {
    fn new(handles: &'a [HANDLE; 3]) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: a size query, which fails by design and sets `size`.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: `list` has at least `size` bytes.
        check(unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), 1, 0, &mut size)
        })?;
        // From here on, dropping it deletes the list.
        let mut made = Self {
            list,
            _handles: handles,
        };
        // SAFETY: an initialised list with room for one attribute, and an
        // array of open, inheritable handles that outlives it.
        check(unsafe {
            UpdateProcThreadAttribute(
                made.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        })?;
        Ok(made)
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list.as_mut_ptr().cast()
    }
}

impl Drop for HandleList<'_> {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`, and deleted once.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

pub(super) fn spawn(plan: &Plan) -> io::Result<Started> {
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

    let mut startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        },
        lpAttributeList: null_mut(),
    };
    let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_DEFAULT_ERROR_MODE;
    // Dropped in the reverse order: the list, its handles, then the lock.
    let starting = starting_a_process();
    let (theirs, pipes) = match plan.check {
        true => Inherited::new().map(|(theirs, ours)| (Some(theirs), Some(ours)))?,
        false => (None, None),
    };
    let handles = theirs.as_ref().map(Inherited::handles);
    let mut list = handles.as_ref().map(HandleList::new).transpose()?;
    if let (Some([input, output, error]), Some(list)) = (handles, &mut list) {
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = input;
        startup.StartupInfo.hStdOutput = output;
        startup.StartupInfo.hStdError = error;
        startup.lpAttributeList = list.as_ptr();
        flags |= EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;
    }
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: every string is NUL-terminated and outlives the call; the
    // command line buffer is writable, as CreateProcessW requires; the
    // environment block is double-NUL-terminated UTF-16. `startup` begins with
    // a STARTUPINFOW of the size in `cb`; the flags say whether the rest of it,
    // with a live attribute list, counts.
    check(unsafe {
        CreateProcessW(
            application.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            i32::from(list.is_some()),
            flags,
            environment.as_ptr().cast(),
            directory.as_ptr(),
            (&raw const startup).cast(),
            &mut info,
        )
    })?;
    // The product has its own copies now. Closing these lets each side see
    // when the other closes.
    drop(list);
    drop(theirs);
    drop(starting);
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
    Ok(Started {
        process: Box::new(JobProcess {
            job,
            iocp,
            process,
            exit: None,
        }),
        pipes,
    })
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

    fn stop(&mut self) -> io::Result<()> {
        // SAFETY: our job, which holds only what this product started.
        check(unsafe { TerminateJobObject(self.job.as_raw_handle() as HANDLE, 1) })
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

    fn ping(times: u32, check: bool) -> Plan {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        Plan {
            program: system.join("PING.EXE"),
            arguments: ["-n", &times.to_string(), "127.0.0.1"]
                .map(str::to_owned)
                .into(),
            working_directory: system,
            path: None,
            check,
        }
    }

    #[test]
    fn a_checked_product_gets_its_pipes_and_no_other_handle() {
        use std::io::Read;
        // Something else in this process that could be inherited.
        let (mut reader, writer) = io::pipe().unwrap();
        set_inheritable(&writer, true).unwrap();
        let mut started = spawn(&ping(30, true)).unwrap();
        drop(writer);
        // Had the product inherited it too, this would wait for its exit.
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        assert!(started.process.is_running().unwrap());

        let mut pipes = started.pipes.take().unwrap();
        drop(pipes.input);
        let mut first = [0u8; 1];
        pipes.output.read_exact(&mut first).unwrap();
        started.process.stop().unwrap();
        // Nothing here still holds the product's end of its output.
        pipes.output.read_to_end(&mut Vec::new()).unwrap();
        assert_eq!(started.process.wait().unwrap().code, Some(1));
        assert!(!started.process.is_running().unwrap());
    }

    #[test]
    fn a_product_without_the_check_gets_no_pipes() {
        let mut started = spawn(&ping(1, false)).unwrap();
        assert!(started.pipes.is_none());
        started.process.wait().unwrap();
    }
}
