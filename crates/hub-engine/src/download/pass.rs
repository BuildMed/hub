//! Downloads for the signed-in account's licence, without a tester key.
//!
//! The portal gives out a **download pass** for one product and track, which
//! the Worker checks on every request. A pass lasts five minutes, or until the
//! licence ends. [`Passes`] keeps the current one in memory, shares it between
//! parallel requests and gets the next one while a download runs.
//!
//! **A pass is a credential.** It goes to the Worker's one origin and nowhere
//! else: its header is marked sensitive and nothing here can be formatted.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::HeaderValue;
use serde::Deserialize;
use thiserror::Error;
use tokio::time::Instant;

use super::{SourceError, Track};
use crate::launch::pass::is_pass_shaped;
use crate::licences::{Asked, Portal};
use crate::sign_in::{SignIn, SignInError};

const PATH: &str = "/functions/v1/licence-pass";
/// How long a pass is used before the next one is fetched. One that ends
/// sooner, with its licence, is refused by the Worker, which has the same effect.
const USED_FOR: Duration = Duration::from_secs(4 * 60);
/// The portal's limit counts requests per minute, and a full minute without
/// one always clears it.
const RATE_LIMITED_FOR: Duration = Duration::from_secs(60);
/// How long a failure answers for the parallel requests and their retries.
const FAILED_FOR: Duration = Duration::from_secs(5);

/// Why there is no pass, where asking again won't help.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NoPass {
    #[error("the account has no current licence for this product")]
    NoLicence,
    #[error("the account's licence doesn't include Development")]
    DevelopmentNotIncluded,
    #[error("nobody is signed in, or the session has ended")]
    SignInRequired,
    #[error("the secure connection failed over certificate dates")]
    ClockWrong,
    /// The Worker refused a pass the portal had just made.
    #[error("the download service didn't accept the licence")]
    NotAccepted,
    /// The Worker took the pass, but it doesn't cover this object: it isn't
    /// part of a release the track still offers.
    #[error("the licence doesn't cover this file")]
    NotCovered,
}

/// Why there is no pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassError {
    /// Asking again won't help.
    No(NoPass),
    /// Too many were asked for in the last minute.
    RateLimited,
    /// Asking again may work.
    Unavailable(String),
}

impl From<NoPass> for PassError {
    fn from(why: NoPass) -> Self {
        Self::No(why)
    }
}

impl From<PassError> for SourceError {
    fn from(error: PassError) -> Self {
        let why = match error {
            PassError::No(why) => return why.into(),
            PassError::RateLimited => "too many were asked for".into(),
            PassError::Unavailable(why) => why,
        };
        SourceError::Unavailable(format!("no download pass: {why}"))
    }
}

/// A pass as an `Authorization` header, marked sensitive.
pub struct DownloadPass(HeaderValue);

impl DownloadPass {
    /// Only the Worker can check a pass. This keeps anything but the shape of
    /// one out of the header.
    pub fn parse(text: &str) -> Option<Self> {
        if !is_pass_shaped(text) {
            return None;
        }
        let mut header = HeaderValue::from_str(&format!("Bearer {text}")).ok()?;
        header.set_sensitive(true);
        Some(Self(header))
    }
}

/// Where passes come from: the portal, for the signed-in account.
pub trait PassSource: Send + Sync {
    fn issue<'a>(&'a self, track: &'a Track) -> Asked<'a, DownloadPass, PassError>;
}

/// The last answer for one product and track, until it is too old.
#[derive(Default)]
enum Held {
    #[default]
    Nothing,
    Pass(HeaderValue, Instant),
    Failed(PassError, Instant),
}

#[derive(Default)]
struct Slot {
    held: tokio::sync::Mutex<Held>,
    /// Counts answers, so a request that waited for one knows it is new.
    answers: AtomicU64,
}

/// The passes in use, one for each product and track.
pub struct Passes {
    source: Box<dyn PassSource>,
    account: Mutex<OfAccount>,
}

/// What belongs to the account that is signed in now.
#[derive(Default)]
struct OfAccount {
    slots: HashMap<String, Arc<Slot>>,
    now: PassHolder,
}

/// Which account a download is for, by how many have signed out before it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PassHolder(u64);

impl Passes {
    pub fn new(source: impl PassSource + 'static) -> Self {
        Self {
            source: Box::new(source),
            account: Mutex::default(),
        }
    }

    fn account(&self) -> MutexGuard<'_, OfAccount> {
        self.account.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Who is signed in now, for the requests of a download that starts.
    pub(super) fn holder(&self) -> PassHolder {
        self.account().now
    }

    /// Forgets every pass: the account has signed out. Its downloads get no
    /// more, whoever signs in next.
    pub fn clear(&self) {
        let mut account = self.account();
        account.slots.clear();
        account.now.0 += 1;
    }

    fn still(&self, holder: PassHolder) -> Result<(), SourceError> {
        if self.holder() != holder {
            return Err(NoPass::SignInRequired.into());
        }
        Ok(())
    }

    /// The header for a request for `track`, for `holder` alone. `refused` is
    /// one the Worker has just refused, so it isn't given again.
    pub(super) async fn header(
        &self,
        track: &Track,
        holder: PassHolder,
        refused: Option<&HeaderValue>,
    ) -> Result<HeaderValue, SourceError> {
        let slot = {
            let mut account = self.account();
            let name = format!("{}/{}", track.product, track.name());
            Arc::clone(account.slots.entry(name).or_default())
        };
        // Whoever comes first asks; the others wait and share the answer.
        let before = slot.answers.load(Ordering::SeqCst);
        let mut held = slot.held.lock().await;
        self.still(holder)?;
        let shared = slot.answers.load(Ordering::SeqCst) != before;
        match &*held {
            Held::Pass(header, until) if Some(header) != refused && Instant::now() < *until => {
                return Ok(header.clone());
            }
            Held::Failed(error, _) if shared => return Err(error.clone().into()),
            Held::Failed(PassError::RateLimited, until) => {
                tokio::time::sleep_until(*until).await;
                self.still(holder)?;
            }
            Held::Failed(error, until) if Instant::now() < *until => {
                return Err(error.clone().into());
            }
            _ => {}
        }
        *held = Held::Nothing;
        let asked = Instant::now();
        let answer = self.source.issue(track).await;
        slot.answers.fetch_add(1, Ordering::SeqCst);
        self.still(holder)?;
        match answer {
            Ok(DownloadPass(header)) => {
                *held = Held::Pass(header.clone(), asked + USED_FOR);
                Ok(header)
            }
            Err(error) => {
                let wait = match error {
                    // For those already waiting only: the player may get a
                    // licence and try again at once.
                    PassError::No(_) => Duration::ZERO,
                    PassError::RateLimited => RATE_LIMITED_FOR,
                    _ => FAILED_FOR,
                };
                *held = Held::Failed(error.clone(), Instant::now() + wait);
                Err(error.into())
            }
        }
    }
}

impl<P: SignIn> PassSource for Portal<P> {
    fn issue<'a>(&'a self, track: &'a Track) -> Asked<'a, DownloadPass, PassError> {
        Box::pin(async move {
            let body = serde_json::json!({
                "product": track.product.as_str(),
                "track": track.name(),
            })
            .to_string();
            let answer = self
                .ask(PATH, Some(body), |status, _| {
                    status == StatusCode::UNAUTHORIZED
                })
                .await;
            match answer {
                Ok((status, reply)) => read(status, &reply),
                Err(SignInError::SignedOut | SignInError::Rejected) => {
                    Err(NoPass::SignInRequired.into())
                }
                Err(SignInError::ClockWrong) => Err(NoPass::ClockWrong.into()),
                Err(e) => Err(PassError::Unavailable(format!("{e:?}"))),
            }
        })
    }
}

fn read(status: StatusCode, reply: &[u8]) -> Result<DownloadPass, PassError> {
    #[derive(Deserialize)]
    struct Issued {
        pass: String,
    }
    #[derive(Deserialize)]
    struct Refused {
        error: String,
    }
    if status == StatusCode::OK {
        return serde_json::from_slice(reply)
            .ok()
            .and_then(|Issued { pass }| DownloadPass::parse(&pass))
            .ok_or_else(|| PassError::Unavailable("the reply makes no sense".into()));
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(NoPass::SignInRequired.into());
    }
    let error = serde_json::from_slice(reply).map(|Refused { error }| error);
    Err(match error.as_deref() {
        Ok("no_licence") => NoPass::NoLicence.into(),
        Ok("development_not_included") => NoPass::DevelopmentNotIncluded.into(),
        _ if status == StatusCode::TOO_MANY_REQUESTS => PassError::RateLimited,
        // An outage, or something in front of the portal: worth another try
        // after a while. The code alone goes into the detail.
        _ => PassError::Unavailable(format!("HTTP {}", status.as_u16())),
    })
}

#[cfg(test)]
mod tests;
