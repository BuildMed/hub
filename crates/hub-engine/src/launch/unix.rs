//! Starting a product on Unix (development platforms only): a new process
//! group, so the processes the product starts are counted until they exit.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::{ExitCode, Plan, Process};

/// How often a finished product's process group is checked again.
const POLL: Duration = Duration::from_millis(100);

pub(super) fn spawn(plan: &Plan) -> io::Result<Box<dyn Process>> {
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.arguments)
        .current_dir(&plan.working_directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    match &plan.path {
        Some(path) => command.env("PATH", path),
        None => command.env_remove("PATH"),
    };
    let child = command.spawn()?;
    Ok(Box::new(Group { child, exit: None }))
}

struct Group {
    child: Child,
    exit: Option<ExitCode>,
}

impl Group {
    /// Whether any process is left in the group (the first one's id).
    fn group_alive(&self) -> io::Result<bool> {
        let pgid = self.child.id() as libc::pid_t;
        // SAFETY: kill with signal 0 only checks; a negative pid names the group.
        if unsafe { libc::kill(-pgid, 0) } == 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::ESRCH) => Ok(false),
            // A process we may not signal is still a process.
            Some(libc::EPERM) => Ok(true),
            _ => Err(e),
        }
    }
}

fn exit_of(status: std::process::ExitStatus) -> ExitCode {
    // `code()` is `None` when a signal ended it.
    ExitCode {
        code: status.code(),
    }
}

impl Process for Group {
    fn wait(&mut self) -> io::Result<ExitCode> {
        let exit = match self.exit {
            Some(exit) => exit,
            None => {
                let exit = exit_of(self.child.wait()?);
                self.exit = Some(exit);
                exit
            }
        };
        while self.group_alive()? {
            std::thread::sleep(POLL);
        }
        Ok(exit)
    }

    fn is_running(&mut self) -> io::Result<bool> {
        if self.exit.is_none() {
            match self.child.try_wait()? {
                None => return Ok(true),
                Some(status) => self.exit = Some(exit_of(status)),
            }
        }
        self.group_alive()
    }
}
