//! The player's answer, and the ticket that comes with a yes.
//!
//! It is one account's answer on this PC, kept in a file of the hub's own.
//! **A yes has two halves:** the ticket in this file and the same one in the
//! reports folder, where MedSim finds it. Taking either away is a no that
//! lasts, also for a second open hub and after a restart: nothing ever puts a
//! ticket back. At worst the player is asked again.
//!
//! Both are read anew each time, as two hubs may be open at once. Every change
//! needs the hold that also keeps the session as it is ([`Account::hold`]), so
//! that an answer never outlives, or meets, another account's sign-in.
//!
//! [`Account::hold`]: crate::sign_in::Account::hold

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{Outbox, Uuid};
use crate::install::fs::FsError;
use crate::sign_in::{AccountId, Handover, Held};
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

/// A yes that the player ended while nothing could be changed on the disk. It
/// stays ended for as long as the hub is open, and the next look takes its
/// ticket away if that works by then. A later yes has another ticket, unless
/// it is given in another hub while that one still finds this yes.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Ticket(Uuid),
    /// Nor could the ticket be read, so it may be any.
    Every,
}

/// This user's reports: the folder, and whether they may be sent.
pub struct Reports {
    outbox: Outbox,
    file: PathBuf,
    ended: Mutex<Option<Ended>>,
}

impl Reports {
    /// `file` is where the answer is kept. Nobody but the hub writes there.
    pub fn new(outbox: Outbox, file: PathBuf) -> Self {
        Self {
            outbox,
            file,
            ended: Mutex::default(),
        }
    }

    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// This account's answer, or `None` if it wasn't asked yet, or not in
    /// these words.
    pub fn answer(&self, who: &AccountId) -> io::Result<Option<bool>> {
        match self.kept(who)?.map(|kept| kept.ticket) {
            None => Ok(None),
            Some(Some(ticket)) if !self.has_ended(&ticket) => Ok(self.ticket(who)?.map(|_| true)),
            Some(_) => Ok(Some(false)),
        }
    }

    /// The ticket of now, after this account's yes.
    pub fn ticket(&self, who: &AccountId) -> io::Result<Option<Uuid>> {
        let ticket = self.kept(who)?.and_then(|kept| kept.ticket);
        let Some(ticket) = ticket.filter(|ticket| !self.has_ended(ticket)) else {
            return Ok(None);
        };
        let given = self.outbox.ticket().map_err(io::Error::other)?;
        Ok(Some(ticket).filter(|ticket| given.as_ref() == Some(ticket)))
    }

    fn has_ended(&self, ticket: &Uuid) -> bool {
        match &*self.ended.lock().unwrap_or_else(|e| e.into_inner()) {
            None => false,
            Some(Ended::Ticket(ended)) => ended == ticket,
            Some(Ended::Every) => true,
        }
    }

    fn has_ended_every(&self) -> bool {
        let ended = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        *ended == Some(Ended::Every)
    }

    fn set_ended(&self, ended: Option<Ended>) {
        *self.ended.lock().unwrap_or_else(|e| e.into_inner()) = ended;
    }

    /// The same, and empties the folder if there is none. `who` is signed in
    /// now, as read under this hold. If nobody is, a yes without a sign-out
    /// waits for its account, whose session ended by itself.
    ///
    /// What can't be read now may be either, so then nothing changes. What
    /// can't be deleted now is tried again the next time.
    pub fn tidy(&self, held: &Held, who: Option<&AccountId>) -> io::Result<Option<Uuid>> {
        let waits_for = match who {
            Some(who) => Some(who.clone()),
            None => self.read()?.map(|kept| kept.account),
        };
        let ticket = match &waits_for {
            Some(account) => self.ticket(account)?,
            None => None,
        };
        // Another hub's new ticket isn't this one's to delete. Nor can it be
        // told from the old one after a no that couldn't read that.
        let may_be_new = !held.is_alone() || self.has_ended_every();
        if ticket.is_none() && !may_be_new {
            let _ = self.outbox.clear();
        }
        Ok(ticket)
    }

    /// Keeps the player's answer. `who` is signed in now, as read under this
    /// hold.
    ///
    /// A yes lets MedSim write reports from its next start on, with a new
    /// ticket, unless it was yes already. A no deletes what waits. It holds even
    /// if this returns an error, but then the player may be asked again.
    pub fn say(&self, held: &Held, who: &AccountId, yes: bool) -> io::Result<()> {
        let keep = |ticket: Option<&Uuid>| {
            self.keep(&Kept {
                schema: SCHEMA,
                account: who.clone(),
                wording: WORDING,
                ticket: ticket.cloned(),
            })
        };
        if yes {
            if !held.is_alone() {
                return Err(io::Error::other("another hub may be changing it"));
            }
            if self.ticket(who)?.is_some() {
                return Ok(());
            }
            let ticket = Uuid::random().ok_or_else(|| io::Error::other("no random numbers"))?;
            // What was written before has another ticket, or none.
            let _ = self.outbox.clear();
            keep(Some(&ticket))?;
            self.outbox.give(&ticket).map_err(io::Error::other)?;
            self.set_ended(None);
            return Ok(());
        }
        // A yes has it in both places, so either will do.
        let given = self.outbox.ticket().ok().flatten();
        let given = given.or_else(|| self.read().ok()??.ticket);
        // Any one of these ends a yes for good.
        let revoked = self.outbox.revoke().is_ok();
        let outcome = keep(None);
        if revoked || outcome.is_ok() || self.forget().is_ok() {
            self.set_ended(None);
        } else {
            self.set_ended(Some(given.map_or(Ended::Every, Ended::Ticket)));
        }
        let _ = self.outbox.clear();
        outcome
    }

    /// Ends the answer with a sign-out, or when another account signs in. Only
    /// the account that gave it finds it again, after a session that ended by
    /// itself. Fails only if MedSim could still find the ticket.
    ///
    /// It goes on even if the hold keeps nobody out: a sign-out that fails is
    /// worse than being asked again.
    pub fn hand_over(&self, _held: &Held, to: Handover<'_>) -> Result<(), FsError> {
        if let Handover::Arrives(Some(account)) = to
            && matches!(self.read(), Ok(Some(kept)) if kept.account == *account)
        {
            return Ok(());
        }
        self.outbox.revoke()?;
        self.set_ended(None);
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

    /// The answer before its rename.
    fn unfinished(&self) -> PathBuf {
        self.file.with_extension("json.new")
    }

    fn forget(&self) -> io::Result<()> {
        let _ = fs::remove_file(self.unfinished());
        match fs::remove_file(&self.file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    /// Writes the file whole or not at all.
    fn keep(&self, kept: &Kept) -> io::Result<()> {
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder)?;
        }
        // Left by a hub that was ended while it wrote.
        let temp = self.unfinished();
        let _ = fs::remove_file(&temp);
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
