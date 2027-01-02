//! The folder MedSim leaves its reports in, and the ticket that lets it.
//!
//! `BuildMed\MedSim\development\reports\` in the user's own data folder. The
//! hub makes it, together with the first ticket. In it:
//!
//! | Name | What it is |
//! |---|---|
//! | `ticket.json` | the ticket, written by the hub only |
//! | `<uuid>.json` | a finished report |
//! | `<uuid>.part` | one being written, or never finished |
//! | `<uuid>.checkpoint` | what a run that ends badly leaves; locked while it lasts |
//!
//! Every other name is left alone. Any program of this user's can write here,
//! so files are opened by handle and links are refused, as in the Library.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::install::fs::{EntryKind, Fs, FsError, OsFs};

use super::Uuid;

/// The longest report.
pub const MAX_REPORT: usize = 32 * 1024;
/// Older files are deleted, sent or not.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How far ahead of the clock a file may be. After a clock was set back, one
/// from further ahead would stay for ever.
const AHEAD: Duration = Duration::from_secs(24 * 60 * 60);

const FOLDERS: [&str; 4] = ["BuildMed", "MedSim", "development", "reports"];
const TICKET: &str = "ticket.json";
/// The ticket before its rename.
const TICKET_PART: &str = "ticket.part";

type Dir = <OsFs as Fs>::Dir;

/// What a report's file holds.
#[derive(Debug, PartialEq, Eq)]
pub enum Contents {
    Bytes(Vec<u8>),
    /// More than [`MAX_REPORT`].
    TooLong,
    /// Waited for too long.
    TooOld,
}

/// This user's reports folder.
#[derive(Debug, Clone)]
pub struct Outbox {
    /// The user's own data folder.
    base: PathBuf,
}

impl Outbox {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    /// `None` where MedSim's Development version doesn't run yet, or if
    /// Windows can't say where the folder is.
    pub fn of_this_user() -> Option<Self> {
        #[cfg(windows)]
        {
            crate::known_folders::local_app_data().ok().map(Self::new)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// The folder, or `None` if it was never made.
    fn open(&self) -> Result<Option<Dir>, FsError> {
        let mut dir = OsFs.open_path(&self.base)?;
        for name in FOLDERS {
            dir = match OsFs.open_dir(&dir, name) {
                Ok(next) => next,
                Err(FsError::NotFound) => return Ok(None),
                Err(e) => return Err(e),
            };
        }
        Ok(Some(dir))
    }

    fn open_or_make(&self) -> Result<Dir, FsError> {
        let mut dir = OsFs.open_path(&self.base)?;
        for name in FOLDERS {
            dir = match OsFs.create_dir(&dir, name) {
                Err(FsError::Exists) => OsFs.open_dir(&dir, name)?,
                made => made?,
            };
        }
        Ok(dir)
    }

    /// Lets MedSim write reports with `ticket`, from its next start on.
    /// Does nothing if the folder already holds it.
    pub fn give(&self, ticket: &Uuid) -> Result<(), FsError> {
        let dir = self.open_or_make()?;
        let text = format!("{{\"schema\": 1, \"ticket\": \"{ticket}\"}}");
        if let Ok((file, _)) = OsFs.open_read(&dir, TICKET) {
            let mut held = Vec::new();
            let limit = text.len() as u64 + 1;
            if file.take(limit).read_to_end(&mut held).is_ok() && held == text.as_bytes() {
                return Ok(());
            }
        }
        // Left by a hub that was ended while it wrote.
        gone(OsFs.remove_leaf(&dir, TICKET_PART))?;
        let mut file = OsFs.create_new(&dir, TICKET_PART, false)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        OsFs.commit_file(&file, &dir, TICKET_PART, &dir, TICKET)?;
        Ok(())
    }

    /// Takes the ticket back and deletes everything that waits. The checkpoint
    /// of a run that still goes on stays: with its old ticket, nothing that
    /// comes of it is ever sent.
    pub fn clear(&self) -> Result<(), FsError> {
        let Some(dir) = self.open()? else {
            return Ok(());
        };
        let ticket = gone(OsFs.remove_leaf(&dir, TICKET));
        let part = gone(OsFs.remove_leaf(&dir, TICKET_PART));
        // One file that can't be deleted keeps none of the others.
        let mut outcome = ticket.and(part);
        for (name, _) in ours(&dir)? {
            if name.ends_with(".checkpoint") && is_locked(&dir, &name) {
                continue;
            }
            outcome = outcome.and(gone(OsFs.remove_file(&dir, &name)));
        }
        outcome
    }

    /// The finished reports. Also deletes what was never finished and is too
    /// old to be still written.
    pub fn waiting(&self) -> Result<Vec<Uuid>, FsError> {
        let Some(dir) = self.open()? else {
            return Ok(Vec::new());
        };
        let mut finished = Vec::new();
        for (name, id) in ours(&dir)? {
            if name.ends_with(".json") {
                finished.push(id);
            } else if name.ends_with(".part")
                && OsFs.open_read(&dir, &name).is_ok_and(|(f, _)| is_old(&f))
            {
                let _ = OsFs.remove_file(&dir, &name);
            }
        }
        Ok(finished)
    }

    /// `None` if the report is gone: MedSim deletes some too.
    pub fn read(&self, id: &Uuid) -> Result<Option<Contents>, FsError> {
        let Some(dir) = self.open()? else {
            return Ok(None);
        };
        let file = match OsFs.open_read(&dir, &file_name(id)) {
            Ok((file, _)) => file,
            Err(FsError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        if is_old(&file) {
            return Ok(Some(Contents::TooOld));
        }
        let mut bytes = Vec::new();
        file.take(MAX_REPORT as u64 + 1).read_to_end(&mut bytes)?;
        Ok(Some(if bytes.len() > MAX_REPORT {
            Contents::TooLong
        } else {
            Contents::Bytes(bytes)
        }))
    }

    pub fn delete(&self, id: &Uuid) -> Result<(), FsError> {
        match self.open()? {
            Some(dir) => gone(OsFs.remove_file(&dir, &file_name(id))),
            None => Ok(()),
        }
    }
}

fn file_name(id: &Uuid) -> String {
    format!("{id}.json")
}

/// Somebody else having deleted it is as good.
fn gone(removed: Result<(), FsError>) -> Result<(), FsError> {
    match removed {
        Err(FsError::NotFound) => Ok(()),
        other => other,
    }
}

/// The plain files named as MedSim names its own.
fn ours(dir: &Dir) -> Result<Vec<(String, Uuid)>, FsError> {
    let entries = OsFs.list(dir)?.into_iter();
    Ok(entries
        .filter(|e| e.kind == EntryKind::File)
        .filter_map(|e| {
            let (id, end) = e.name.split_once('.')?;
            let id = Uuid::parse(id)?;
            matches!(end, "json" | "part" | "checkpoint").then_some((e.name, id))
        })
        .collect())
}

/// Whether the run that wrote this checkpoint still holds it.
fn is_locked(dir: &Dir, name: &str) -> bool {
    match OsFs.open_read(dir, name) {
        // Closing the file lets go of the lock.
        Ok((file, _)) => file.try_lock_shared().is_err(),
        Err(e) => !matches!(e, FsError::NotFound),
    }
}

/// By the time it was last written.
fn is_old(file: &std::fs::File) -> bool {
    let written = file.metadata().and_then(|m| m.modified());
    written.is_ok_and(|at| match SystemTime::now().duration_since(at) {
        Ok(age) => age > KEEP,
        Err(ahead) => ahead.duration() > AHEAD,
    })
}
