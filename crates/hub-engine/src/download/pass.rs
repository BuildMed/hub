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
use std::sync::{Arc, Mutex, PoisonError};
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
    /// [`SourceError::Unavailable`] if asking again may work.
    fn issue<'a>(&'a self, track: &'a Track) -> Asked<'a, DownloadPass, SourceError>;
}

#[derive(Default)]
struct Held(Option<(HeaderValue, Instant)>);

/// The passes in use, one for each product and track.
pub struct Passes {
    source: Box<dyn PassSource>,
    held: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Held>>>>,
}

impl Passes {
    pub fn new(source: impl PassSource + 'static) -> Self {
        Self {
            source: Box::new(source),
            held: Mutex::default(),
        }
    }

    /// Forgets every pass: the account has signed out. One being fetched just
    /// now is used for the request that wanted it and then dropped.
    pub fn clear(&self) {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The header for a request for `track`. `refused` is one the Worker has
    /// just refused, so it isn't given again.
    pub(super) async fn header(
        &self,
        track: &Track,
        refused: Option<&HeaderValue>,
    ) -> Result<HeaderValue, SourceError> {
        let slot = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            let name = format!("{}/{}", track.product, track.name());
            Arc::clone(held.entry(name).or_default())
        };
        // Whoever comes first asks; the others wait and share the answer.
        let mut slot = slot.lock().await;
        if let Some((header, until)) = &slot.0
            && Some(header) != refused
            && Instant::now() < *until
        {
            return Ok(header.clone());
        }
        slot.0 = None;
        let asked = Instant::now();
        let DownloadPass(header) = self.source.issue(track).await?;
        slot.0 = Some((header.clone(), asked + USED_FOR));
        Ok(header)
    }
}

impl<P: SignIn> PassSource for Portal<P> {
    fn issue<'a>(&'a self, track: &'a Track) -> Asked<'a, DownloadPass, SourceError> {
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
                Err(e) => Err(unavailable(&format!("{e:?}"))),
            }
        })
    }
}

fn unavailable(why: &str) -> SourceError {
    SourceError::Unavailable(format!("no download pass: {why}"))
}

fn read(status: StatusCode, reply: &[u8]) -> Result<DownloadPass, SourceError> {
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
            .ok_or_else(|| unavailable("the reply makes no sense"));
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(NoPass::SignInRequired.into());
    }
    let error = serde_json::from_slice(reply).map(|Refused { error }| error);
    Err(match error.as_deref() {
        Ok("no_licence") => NoPass::NoLicence.into(),
        Ok("development_not_included") => NoPass::DevelopmentNotIncluded.into(),
        // A rate limit, an outage, or something in front of the portal: worth
        // another try after a while. The code alone goes into the detail.
        _ => unavailable(&format!("HTTP {}", status.as_u16())),
    })
}

#[cfg(test)]
mod tests;
