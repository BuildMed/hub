//! Sends the reports that wait, one at a time, to the portal.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::{Report, Reports, Uuid, Verdict, WORDING, judge};
use crate::net;
use crate::portal_api::{Api, Reply};
use crate::sign_in::{AccessToken, Account, AccountId, Held, SignIn, SignInError};
use crate::strict;

const PATH: &str = "/functions/v1/development-report";
const TIMEOUT: Duration = Duration::from_secs(20);
/// More than any reply that makes sense.
const MAX_REPLY: usize = 4096;
/// How often to look for new files. MedSim may also close while no hub is
/// open, or belong to a hub that was open before.
const EVERY: Duration = Duration::from_secs(15 * 60);
/// The first wait after a failure. Each further one is twice as long.
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(2 * 60 * 60);
/// The longest wait that the portal can ask for.
const LONGEST_ASKED: Duration = Duration::from_secs(24 * 60 * 60);

/// What an answer means for the file.
#[derive(Debug, PartialEq, Eq)]
enum Fate {
    /// The portal has it, or never will.
    Delete,
    /// Newer than the portal. Not again until the hub restarts.
    SetAside,
    /// The token isn't good any more.
    Renew,
    /// Not now: for at least this long, if the portal says.
    Wait(Option<Duration>),
}

/// Only what the portal's own answers say, status and body, counts for a file.
/// The platform in front of it can answer too, with any status.
fn fate(reply: &Reply, id: &Uuid) -> Fate {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Stored {
        stored: Uuid,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Refused {
        error: String,
    }
    let body = reply.body.as_deref().unwrap_or_default();
    let refused = || {
        strict::from_slice::<Refused>(body)
            .map(|refused| refused.error)
            .unwrap_or_default()
    };
    match reply.status {
        StatusCode::OK if strict::from_slice::<Stored>(body).is_ok_and(|s| s.stored == *id) => {
            Fate::Delete
        }
        StatusCode::BAD_REQUEST if refused() == "malformed" => Fate::Delete,
        StatusCode::PAYLOAD_TOO_LARGE if refused() == "too_large" => Fate::Delete,
        StatusCode::CONFLICT if refused() == "unknown_schema" => Fate::SetAside,
        StatusCode::UNAUTHORIZED if refused() == "sign_in_required" => Fate::Renew,
        _ => Fate::Wait(reply.retry_after),
    }
}

/// After this many failures a crash no longer goes before everything else, so
/// that one that always fails isn't in the others' way.
const CRASH_TRIES: u32 = 3;

/// What the hub remembers while it is open. After a restart it begins anew.
#[derive(Default)]
struct Pace {
    /// Nothing is sent before, after a failure without a word about how long.
    not_before: Option<Instant>,
    /// How long the last failure made it wait.
    wait: Duration,
    /// Until when the portal asked each account to wait. Nothing but the time
    /// ends it.
    asked: HashMap<AccountId, Instant>,
    /// How often each report failed.
    failed: HashMap<Uuid, u32>,
    aside: HashSet<Uuid>,
}

impl Pace {
    fn back_off(&mut self, asked: Option<(AccountId, Duration)>) {
        let now = Instant::now();
        let Some((who, time)) = asked else {
            self.wait = (self.wait * 2).clamp(FIRST_WAIT, LONGEST_WAIT);
            self.not_before = Some(now + self.wait);
            return;
        };
        self.asked.retain(|_, until| *until > now);
        self.asked.insert(who, now + time.min(LONGEST_ASKED));
    }

    fn go_on(&mut self) {
        self.wait = Duration::ZERO;
        self.not_before = None;
    }

    fn may_send(&self, who: &AccountId) -> bool {
        let now = Instant::now();
        let waits = [self.not_before.as_ref(), self.asked.get(who)];
        waits.into_iter().flatten().all(|until| *until <= now)
    }

    /// How long until the next look. What is over already doesn't count: it
    /// stays here until something is sent, which may be never.
    fn next(&self) -> Duration {
        let now = Instant::now();
        let waits = self.not_before.iter().chain(self.asked.values());
        waits
            .filter(|until| **until > now)
            .map(|until| *until - now)
            .fold(EVERY, Duration::min)
    }
}

/// Why no further report is sent this time.
enum Stop {
    /// Nobody is signed in, or the answer isn't yes any more.
    Quiet,
    BackOff(Option<(AccountId, Duration)>),
}

/// A request that has begun.
type Begun = Pin<Box<dyn Future<Output = Result<Reply, net::Failure>> + Send>>;

pub struct Sender<P> {
    account: Arc<Account<P>>,
    api: Api,
    reports: Arc<Reports>,
    pace: Mutex<Pace>,
    wake: Notify,
}

impl<P: SignIn + 'static> Sender<P> {
    /// `api` and `key` as [`crate::sign_in::Supabase::new`] takes them.
    pub fn new(
        api: &str,
        key: &str,
        account: Arc<Account<P>>,
        reports: Arc<Reports>,
    ) -> Result<Self, SignInError> {
        Ok(Self {
            account,
            api: Api::new(api, key)?,
            reports,
            pace: Mutex::default(),
            wake: Notify::new(),
        })
    }

    fn pace(&self) -> MutexGuard<'_, Pace> {
        self.pace.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Looks for reports now, if it isn't waiting after a failure.
    pub fn look(&self) {
        self.wake.notify_one();
    }

    /// Somebody has signed in: what failed before may work now. If the portal
    /// asked this account to wait, it still does.
    pub fn signed_in(&self) {
        self.pace().go_on();
        self.look();
    }

    /// Sends what waits, for as long as the hub is open.
    pub async fn run(self: Arc<Self>) {
        loop {
            self.round().await;
            let next = self.pace().next();
            tokio::select! {
                () = tokio::time::sleep(next) => {}
                () = self.wake.notified() => {}
            }
        }
    }

    /// Clears up, then sends until nothing waits or something fails.
    async fn round(self: &Arc<Self>) {
        let this = Arc::clone(self);
        let waiting = tokio::task::spawn_blocking(move || this.clear_up()).await;
        for id in waiting.unwrap_or_default() {
            match self.send(&id).await {
                Ok(()) => {}
                Err(Stop::Quiet) => return,
                Err(Stop::BackOff(asked)) => {
                    let mut pace = self.pace();
                    *pace.failed.entry(id).or_default() += 1;
                    pace.back_off(asked);
                    return;
                }
            }
        }
    }

    /// Deletes what is too old or can't be sent, and returns what can be sent
    /// now, in that order.
    fn clear_up(&self) -> Vec<Uuid> {
        let waiting = self.reports.outbox().waiting().unwrap_or_default();
        {
            let mut pace = self.pace();
            pace.failed.retain(|id, _| waiting.contains(id));
            pace.aside.retain(|id| waiting.contains(id));
        }
        let who = {
            // Nobody signs in or out, or answers, until it is tidy.
            let held = self.account.hold();
            let Ok(who) = self.account.who() else {
                return Vec::new();
            };
            if !held.is_alone() {
                return Vec::new();
            }
            match (self.reports.tidy(&held, who.as_ref()), who) {
                (Ok(Some(_)), Some(who)) => who,
                _ => return Vec::new(),
            }
        };
        let mut found = Vec::new();
        for id in waiting {
            match self.check(&id, &who) {
                Ok(Some(report)) => found.push((report.is_crash(), id)),
                Ok(None) => {}
                Err(_) => return Vec::new(),
            }
        }
        let pace = self.pace();
        if !pace.may_send(&who) {
            return Vec::new();
        }
        found.retain(|(_, id)| !pace.aside.contains(id));
        found.sort_by_key(|(is_crash, id)| {
            let failed = pace.failed.get(id).copied().unwrap_or_default();
            let first = *is_crash && failed < CRASH_TRIES;
            (!first, failed, id.clone())
        });
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// The report in `id`'s file, if it can be sent as `who`. Deletes it if it
    /// never can.
    fn check(&self, id: &Uuid, who: &AccountId) -> Result<Option<Report>, Stop> {
        let outbox = self.reports.outbox();
        // The answer is read after the file. So it is the last word before a
        // request, and a file with another ticket is from before this one.
        let bytes = outbox.read(id);
        let Ok(Some(ticket)) = self.reports.ticket(who) else {
            return Err(Stop::Quiet);
        };
        // One that can't be read now is looked at again next time.
        let Ok(Some(bytes)) = bytes else {
            return Ok(None);
        };
        match judge(&bytes, id, &ticket) {
            Verdict::Send(report) => return Ok(Some(*report)),
            Verdict::Keep => {}
            Verdict::Delete => drop(outbox.delete(id)),
        }
        Ok(None)
    }

    /// Takes the last look at everything that a report needs, and begins its
    /// request, all in the one hold that the caller passes. So a no or a sign-out, in any hub, is either
    /// over before the look, and nothing is sent, or comes after the request
    /// has begun. `None` if this file can't be sent.
    fn begin(
        self: &Arc<Self>,
        held: &Held,
        id: &Uuid,
        token: &AccessToken,
    ) -> Result<Option<Begun>, Stop> {
        // Whoever this token is for must be signed in still, and be the one who
        // said yes, and the ticket in the file the one that came with it. An
        // account that isn't known is nobody's yes.
        let now = self.account.who().ok().flatten();
        let who = now.filter(|now| held.is_alone() && token.account() == Some(now));
        let Some(report) = self.check(id, &who.ok_or(Stop::Quiet)?)? else {
            return Ok(None);
        };
        #[derive(Serialize)]
        struct Body {
            wording: u32,
            report: Report,
        }
        let body = serde_json::to_string(&Body {
            wording: WORDING,
            report,
        })
        .expect("a report serialises");
        let (this, token) = (Arc::clone(self), token.clone());
        let mut request: Begun = Box::pin(async move {
            let request = this
                .api
                .request(PATH, Some(body), &token, TIMEOUT, MAX_REPLY);
            request.await
        });
        // A future does nothing until it is polled. Whoever waits for this one
        // polls it again, so nobody has to be woken for this first time.
        let first = request
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        Ok(Some(match first {
            Poll::Ready(reply) => Box::pin(std::future::ready(reply)),
            Poll::Pending => request,
        }))
    }

    async fn send(self: &Arc<Self>, id: &Uuid) -> Result<(), Stop> {
        let session = self.account.session();
        let mut refused: Option<AccessToken> = None;
        loop {
            let token = self.account.access_token_in(session, refused.as_ref());
            let token = match token.await {
                Ok(token) => token,
                Err(SignInError::SignedOut) => return Err(Stop::Quiet),
                Err(_) => return Err(Stop::BackOff(None)),
            };
            let (this, file, with) = (Arc::clone(self), id.clone(), token.clone());
            let begun = tokio::task::spawn_blocking(move || {
                let held = this.account.hold();
                this.begin(&held, &file, &with)
            });
            let Some(request) = begun.await.unwrap_or(Err(Stop::Quiet))? else {
                return Ok(());
            };
            let reply = request.await.map_err(|_| Stop::BackOff(None))?;
            return match fate(&reply, id) {
                Fate::Delete => {
                    let (reports, file) = (Arc::clone(&self.reports), id.clone());
                    let deleted =
                        tokio::task::spawn_blocking(move || reports.outbox().delete(&file));
                    let _ = deleted.await;
                    self.pace().go_on();
                    Ok(())
                }
                Fate::SetAside => {
                    self.pace().aside.insert(id.clone());
                    Ok(())
                }
                Fate::Renew if refused.is_none() => {
                    refused = Some(token);
                    continue;
                }
                Fate::Renew => Err(Stop::BackOff(None)),
                Fate::Wait(asked) => Err(Stop::BackOff(token.account().cloned().zip(asked))),
            };
        }
    }
}

#[cfg(test)]
mod tests;
