//! The player's answer, and the ticket that comes with a yes.
//!
//! It is one account's answer on this PC, kept in a file of the hub's own.
//! **A yes has two halves:** the ticket in this file and the same one in the
//! reports folder, where MedSim finds it. Taking either away is a no that
//! lasts, also for a second open hub and after a restart: nothing ever puts a
//! ticket back. At worst the player is asked again.
//!
//! Both are read anew each time, as two hubs may be open at once.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::{Outbox, Uuid};
use crate::install::fs::FsError;
use crate::sign_in::{AccountId, Handover};
use crate::strict;

const SCHEMA: u32 = 1;
/// Which wording of the question this hub asks. Raise it with every change of
/// what the question says is sent: an answer to another one doesn't count, and
/// the player is asked again.
pub const WORDING: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    schema: u32,
    account: AccountId,
    wording: u32,
    /// Exactly after a yes.
    ticket: Option<Uuid>,
}

/// This user's reports: the folder, and whether they may be sent.
pub struct Reports {
    outbox: Outbox,
    file: PathBuf,
    /// The player said no and nothing could be changed on the disk. It holds
    /// for as long as the hub is open.
    stopped: AtomicBool,
}

impl Reports {
    /// `file` is where the answer is kept. Nobody but the hub writes there.
    pub fn new(outbox: Outbox, file: PathBuf) -> Self {
        Self {
            outbox,
            file,
            stopped: AtomicBool::new(false),
        }
    }

    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Waits until no other change is under way, in this hub or another. It
    /// ends when the file is closed, so also with the hub.
    fn change(&self) -> io::Result<fs::File> {
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder)?;
        }
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.file.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// This account's answer, or `None` if it wasn't asked yet, or not in
    /// these words.
    pub fn answer(&self, who: &AccountId) -> io::Result<Option<bool>> {
        match self.kept(who)? {
            Some(kept) if kept.ticket.is_none() || self.is_stopped() => Ok(Some(false)),
            _ => Ok(self.ticket(who)?.map(|_| true)),
        }
    }

    /// The ticket of now, after this account's yes.
    pub fn ticket(&self, who: &AccountId) -> io::Result<Option<Uuid>> {
        if self.is_stopped() {
            return Ok(None);
        }
        let Some(ticket) = self.kept(who)?.and_then(|kept| kept.ticket) else {
            return Ok(None);
        };
        let given = self.outbox.ticket().map_err(io::Error::other)?;
        Ok(Some(ticket).filter(|ticket| given.as_ref() == Some(ticket)))
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// The same, and empties the folder if there is none. What can't be read
    /// now may be either, so then nothing changes. What can't be deleted now is
    /// tried again the next time.
    pub fn tidy(&self, who: &AccountId) -> io::Result<Option<Uuid>> {
        let _change = self.change()?;
        let ticket = self.ticket(who)?;
        if ticket.is_none() {
            let _ = self.outbox.clear();
        }
        Ok(ticket)
    }

    /// Keeps the player's answer. A yes lets MedSim write reports from its
    /// next start on, with a new ticket, unless it was yes already. A no
    /// deletes what waits. It holds even if this returns an error, but then the
    /// player may be asked again.
    pub fn say(&self, who: &AccountId, yes: bool) -> io::Result<()> {
        let change = self.change();
        let keep = |ticket: Option<&Uuid>| {
            self.keep(&Kept {
                schema: SCHEMA,
                account: who.clone(),
                wording: WORDING,
                ticket: ticket.cloned(),
            })
        };
        if yes {
            let _change = change?;
            if self.ticket(who)?.is_some() {
                return Ok(());
            }
            let ticket = Uuid::random().ok_or_else(|| io::Error::other("no random numbers"))?;
            // What was written before has another ticket, or none.
            let _ = self.outbox.clear();
            keep(Some(&ticket))?;
            self.outbox.give(&ticket).map_err(io::Error::other)?;
            self.stopped.store(false, Ordering::SeqCst);
            return Ok(());
        }
        // Any one of these ends a yes for good.
        let revoked = self.outbox.revoke().is_ok();
        let outcome = keep(None);
        let ended = revoked || outcome.is_ok() || self.forget().is_ok();
        self.stopped.store(!ended, Ordering::SeqCst);
        let _ = self.outbox.clear();
        outcome
    }

    /// Ends the answer with a sign-out, or when another account signs in. Only
    /// the account that gave it finds it again, after a session that ended by
    /// itself. Fails only if MedSim could still find the ticket.
    pub fn hand_over(&self, to: Handover<'_>) -> Result<(), FsError> {
        let _change = self.change();
        if let Handover::Arrives(Some(account)) = to
            && matches!(self.read(), Ok(Some(kept)) if kept.account == *account)
        {
            return Ok(());
        }
        self.outbox.revoke()?;
        self.stopped.store(false, Ordering::SeqCst);
        // Without its ticket an answer is at most a no, of the account before.
        let _ = self.forget();
        let _ = self.outbox.clear();
        Ok(())
    }

    fn kept(&self, who: &AccountId) -> io::Result<Option<Kept>> {
        let kept = self.read()?;
        Ok(kept.filter(|kept| kept.account == *who && kept.wording == WORDING))
    }

    /// `None` if there is no file, or one this hub can't understand: then the
    /// player is asked again.
    fn read(&self) -> io::Result<Option<Kept>> {
        match fs::read(&self.file) {
            Ok(bytes) => Ok(strict::from_slice::<Kept>(&bytes)
                .ok()
                .filter(|kept| kept.schema == SCHEMA)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn forget(&self) -> io::Result<()> {
        match fs::remove_file(&self.file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    /// Writes the file whole or not at all.
    fn keep(&self, kept: &Kept) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = self
            .file
            .with_extension(format!("json.{}-{n}.new", std::process::id()));
        let written = fs::File::options()
            .write(true)
            .create_new(true)
            .open(&temp)
            .and_then(|mut file| {
                file.write_all(&serde_json::to_vec(kept)?)?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&temp, &self.file));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }
}

#[cfg(test)]
mod tests;
