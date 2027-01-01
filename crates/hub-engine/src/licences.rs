//! The signed-in account's licences, as the portal lists them (#88).
//!
//! For showing and for choosing what to offer. The portal decides again when
//! it signs a launch pass, whatever this PC's clock or this list says.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::net;
use crate::portal_api::Api;
use crate::sign_in::{Account, SignIn, SignInError};

const LIST: &str =
    "/rest/v1/my_licences?select=product_id,expires_at,revoked_at,includes_development";
const REDEEM: &str = "/rest/v1/rpc/redeem_licence_key";
const TIMEOUT: Duration = Duration::from_secs(20);
/// One row per product, so far more than there will be.
const MAX_REPLY: usize = 64 * 1024;

/// One product's licence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Licence {
    pub product: String,
    /// Whether it covers the Development version. Release always is.
    pub development: bool,
    /// Unix seconds. `None` has no end.
    pub ends_at: Option<i64>,
    pub revoked: bool,
}

impl Licence {
    pub fn is_current(&self, now: i64) -> bool {
        !self.revoked && self.ends_at.is_none_or(|end| now < end)
    }
}

#[derive(Deserialize)]
struct Row {
    product_id: String,
    expires_at: Option<String>,
    revoked_at: Option<String>,
    includes_development: bool,
}

impl Row {
    fn licence(self) -> Option<Licence> {
        let ends_at = match self.expires_at {
            None => None,
            Some(text) => Some(
                OffsetDateTime::parse(&text, &Rfc3339)
                    .ok()?
                    .unix_timestamp(),
            ),
        };
        Some(Licence {
            product: self.product_id,
            development: self.includes_development,
            ends_at,
            revoked: self.revoked_at.is_some(),
        })
    }
}

/// A licence key as the player typed it. No `Debug`: it is worth a licence.
pub struct LicenceKey(String);

impl LicenceKey {
    /// `bm_lic_` and 64 hex digits, in either case, with spaces around them
    /// or not. Anything else is a typing mistake the portal needn't count.
    pub fn parse(text: &str) -> Option<Self> {
        let key = text.trim().to_ascii_lowercase();
        let digits = key.strip_prefix("bm_lic_")?;
        (digits.len() == 64 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(Self(key))
    }
}

/// Why a key added no licence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RedeemError {
    /// Not the shape of a licence key.
    NotAKey,
    /// Unknown, used, cancelled or too old. The portal doesn't say which.
    Refused,
    /// This account already has a licence for the product.
    ActiveLicence,
    RateLimited,
    SignedOut,
    Offline,
    ClockWrong,
    Unavailable,
}

impl From<SignInError> for RedeemError {
    fn from(e: SignInError) -> Self {
        match e {
            SignInError::SignedOut | SignInError::Rejected => Self::SignedOut,
            SignInError::Offline => Self::Offline,
            SignInError::ClockWrong => Self::ClockWrong,
            _ => Self::Unavailable,
        }
    }
}

pub type Asked<'a, T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'a>>;

/// Where licences come from.
pub trait LicenceSource: Send + Sync {
    fn list(&self) -> Asked<'_, Vec<Licence>, SignInError>;
    /// Adds `key`'s licence to the account, and returns its product.
    fn redeem<'a>(&'a self, key: &'a LicenceKey) -> Asked<'a, String, RedeemError>;
}

/// The portal, asked with the account's access token.
pub struct Portal<P> {
    account: Arc<Account<P>>,
    api: Api,
}

impl<P: SignIn> Portal<P> {
    pub fn new(api: &str, key: &str, account: Arc<Account<P>>) -> Result<Self, SignInError> {
        Ok(Self {
            account,
            api: Api::new(api, key)?,
        })
    }

    /// Sends a request, and once more with a new access token if `ended` says
    /// the answer may mean that the session is over. A session that really is
    /// can't be refreshed, which signs this PC out. Both go out for the account
    /// that is signed in now, or not at all.
    pub(crate) async fn ask(
        &self,
        path: &str,
        body: Option<String>,
        ended: impl Fn(StatusCode, &[u8]) -> bool,
    ) -> Result<(StatusCode, Vec<u8>), SignInError> {
        let session = self.account.session();
        let mut token = self.account.access_token_in(session, None).await?;
        let mut renewed = false;
        loop {
            let (status, reply) = self
                .api
                .send(path, body.clone(), &token, TIMEOUT, MAX_REPLY)
                .await
                .map_err(|e| match e {
                    net::Failure::Offline => SignInError::Offline,
                    net::Failure::ClockWrong => SignInError::ClockWrong,
                })?;
            let reply = reply.ok_or(SignInError::Unavailable)?;
            if renewed || !ended(status, &reply) {
                return Ok((status, reply));
            }
            renewed = true;
            token = self.account.access_token_in(session, Some(&token)).await?;
        }
    }

    async fn licences(&self) -> Result<Vec<Licence>, SignInError> {
        // An ended session isn't refused here: it just sees no licences.
        let (status, reply) = self
            .ask(LIST, None, |status, reply| {
                status == StatusCode::UNAUTHORIZED || (status == StatusCode::OK && reply == b"[]")
            })
            .await?;
        if status != StatusCode::OK {
            return Err(SignInError::Unavailable);
        }
        let rows: Vec<Row> =
            serde_json::from_slice(&reply).map_err(|_| SignInError::Unavailable)?;
        rows.into_iter()
            .map(Row::licence)
            .collect::<Option<_>>()
            .ok_or(SignInError::Unavailable)
    }

    async fn redeemed(&self, key: &LicenceKey) -> Result<String, RedeemError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Reply {
            ProductId(String),
            Error(String),
        }
        let body = serde_json::json!({ "licence_key": key.0 }).to_string();
        let (status, reply) = self
            .ask(REDEEM, Some(body), |status, _| {
                matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            })
            .await?;
        match (status, serde_json::from_slice(&reply)) {
            (StatusCode::OK, Ok(Reply::ProductId(product))) => Ok(product),
            (StatusCode::OK, Ok(Reply::Error(error))) => Err(match error.as_str() {
                "invalid_or_unavailable" => RedeemError::Refused,
                "active_licence" => RedeemError::ActiveLicence,
                "rate_limited" => RedeemError::RateLimited,
                _ => RedeemError::Unavailable,
            }),
            (StatusCode::TOO_MANY_REQUESTS, _) => Err(RedeemError::RateLimited),
            _ => Err(RedeemError::Unavailable),
        }
    }
}

impl<P: SignIn> LicenceSource for Portal<P> {
    fn list(&self) -> Asked<'_, Vec<Licence>, SignInError> {
        Box::pin(self.licences())
    }

    fn redeem<'a>(&'a self, key: &'a LicenceKey) -> Asked<'a, String, RedeemError> {
        Box::pin(self.redeemed(key))
    }
}

#[cfg(test)]
mod tests;
