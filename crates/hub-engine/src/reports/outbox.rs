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

use std::fs::File;
use std::io::{self, Read, Write};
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

/// The ticket's file is this, the ID, and that.
const BEFORE: &str = "{\"schema\": 1, \"ticket\": \"";
const AFTER: &str = "\"}";

type Dir = <OsFs as Fs>::Dir;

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
        if matches!(held(&dir), Ok(Some(held)) if held == *ticket) {
            return Ok(());
        }
        // Left by a hub that was ended while it wrote.
        gone(OsFs.remove_leaf(&dir, TICKET_PART))?;
        let mut file = OsFs.create_new(&dir, TICKET_PART, false)?;
        file.write_all(format!("{BEFORE}{ticket}{AFTER}").as_bytes())?;
        file.sync_all()?;
        OsFs.commit_file(&file, &dir, TICKET_PART, &dir, TICKET)?;
        Ok(())
    }

    /// The ticket that MedSim finds now. What isn't the hub's own doing, such
    /// as a link, is none.
    pub fn ticket(&self) -> Result<Option<Uuid>, FsError> {
        let held = self.open().and_then(|dir| match dir {
            Some(dir) => held(&dir),
            None => Ok(None),
        });
        match held {
            Err(FsError::Unsafe) => Ok(None),
            held => held,
        }
    }

    /// Takes the ticket back: MedSim writes no reports from its next start on.
    pub fn revoke(&self) -> Result<(), FsError> {
        let dir = match self.open() {
            Ok(Some(dir)) => dir,
            // Nothing that a hub made, and nothing that [`Self::ticket`] finds.
            Ok(None) | Err(FsError::Unsafe) => return Ok(()),
            Err(e) => return Err(e),
        };
        // Nobody reads this one, so it holds nothing up.
        let _ = OsFs.remove_leaf(&dir, TICKET_PART);
        let removed = gone(OsFs.remove_leaf(&dir, TICKET));
        // A folder of that name, for one, can't be removed like a file.
        if removed.is_err() && matches!(self.ticket(), Ok(None)) {
            return Ok(());
        }
        removed
    }

    /// Takes the ticket back and deletes everything that waits. The checkpoint
    /// of a run that still goes on stays: with its old ticket, nothing that
    /// comes of it is ever sent.
    pub fn clear(&self) -> Result<(), FsError> {
        let Some(dir) = self.open()? else {
            return Ok(());
        };
        // One file that can't be deleted keeps none of the others.
        let mut outcome = self.revoke();
        for (name, _) in ours(&dir)? {
            // Held until it is deleted, so no run takes it up in between.
            let held = match name.ends_with(".checkpoint") {
                true => match lock(&dir, &name) {
                    Some(file) => Some(file),
                    None => continue,
                },
                false => None,
            };
            outcome = outcome.and(gone(OsFs.remove_file(&dir, &name)));
            drop(held);
        }
        outcome
    }

    /// The finished reports. Also deletes what has waited, or wasn't finished,
    /// for over 30 days.
    pub fn waiting(&self) -> Result<Vec<Uuid>, FsError> {
        let Some(dir) = self.open()? else {
            return Ok(Vec::new());
        };
        let mut finished = Vec::new();
        for (name, id) in ours(&dir)? {
            if name.ends_with(".checkpoint") {
                continue;
            }
            // One that can't be opened now is looked at again next time.
            match open_plain(&dir, &name).and_then(|file| Ok(is_old(&file)?)) {
                // No other file ever gets this name: each has a new random ID.
                Ok(true) => drop(OsFs.remove_file(&dir, &name)),
                Ok(false) if name.ends_with(".json") => finished.push(id),
                _ => {}
            }
        }
        Ok(finished)
    }

    /// What a report's file holds, but of one over [`MAX_REPORT`] only enough
    /// to show that. `None` if it is gone, as MedSim deletes some too, or has
    /// become too old since it was listed.
    pub fn read(&self, id: &Uuid) -> Result<Option<Vec<u8>>, FsError> {
        let Some(dir) = self.open()? else {
            return Ok(None);
        };
        let file = match open_plain(&dir, &file_name(id)) {
            Ok(file) => file,
            Err(FsError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        if is_old(&file)? {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(MAX_REPORT as u64 + 1).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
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

/// Opens a file that is in this folder only. One with a second name elsewhere
/// isn't MedSim's.
fn open_plain(dir: &Dir, name: &str) -> Result<File, FsError> {
    match OsFs.open_read(dir, name)? {
        (file, meta) if meta.links == 1 => Ok(file),
        _ => Err(FsError::Unsafe),
    }
}

/// The ticket in this folder. One that the hub didn't write is none.
fn held(dir: &Dir) -> Result<Option<Uuid>, FsError> {
    let file = match open_plain(dir, TICKET) {
        Err(FsError::NotFound) => return Ok(None),
        file => file?,
    };
    let mut bytes = Vec::new();
    file.take(1024).read_to_end(&mut bytes)?;
    let text = std::str::from_utf8(&bytes).ok();
    Ok(text
        .and_then(|text| text.strip_prefix(BEFORE)?.strip_suffix(AFTER))
        .and_then(Uuid::parse))
}

/// Takes a checkpoint, unless it is gone or the run that wrote it still holds
/// it. Closing the file lets go of it.
fn lock(dir: &Dir, name: &str) -> Option<File> {
    let (file, _) = OsFs.open_read(dir, name).ok()?;
    file.try_lock_shared().is_ok().then_some(file)
}

/// By the time it was last written.
fn is_old(file: &File) -> io::Result<bool> {
    let written = file.metadata()?.modified()?;
    Ok(match SystemTime::now().duration_since(written) {
        Ok(age) => age > KEEP,
        Err(ahead) => ahead.duration() > AHEAD,
    })
}
