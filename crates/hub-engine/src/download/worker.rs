//! The download Worker as a [`Source`] (ADR 0003; `worker/README.md`, "What a
//! client sees"; #42).
//!
//! - Every reply the Worker writes carries `buildmed-hub-worker: 1`. A reply
//!   without it came from Cloudflare's edge and its body is never used. A 429
//!   without it is the daily quota (error 1027): [`SourceError::DailyQuota`].
//! - Resuming sends `Range: bytes=<n>-` and checks `Content-Range` before
//!   splicing anything onto the bytes already held.
//! - The tester key or download pass goes only in the `Authorization` header, marked sensitive,
//!   to the one configured origin: redirects are never followed, and the
//!   origin must be HTTPS (or plain HTTP on a literal loopback address such
//!   as `127.0.0.1`, for a local `wrangler dev` and tests; never a name like
//!   `localhost`, whose resolution isn't pinned).
//! - TLS is rustls on the `ring` provider with the OS certificate store
//!   (`rustls-platform-verifier`), never bundled roots (`docs/decisions.md`).

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, HeaderValue, RANGE, USER_AGENT};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use thiserror::Error;

use super::Track;
use super::key::TesterKey;
use super::pass::{NoPass, PassHolder, Passes};
use super::source::{ObjectKey, Source, SourceError, quota_resume_at};

/// The header every reply written by the Worker carries.
pub const MARKER_HEADER: &str = "buildmed-hub-worker";
/// The most of an error body read, to find its JSON `error` code.
const MAX_ERROR_BODY: usize = 4096;
/// Why a Worker source couldn't be set up.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorkerConfigError {
    #[error(
        "the Worker address must be an https:// origin (or http:// on a loopback IP address), with no path, query or user name"
    )]
    Origin,
    #[error("couldn't set up TLS: {0}")]
    Tls(String),
}

/// What a request is allowed by.
enum Credential {
    Key(HeaderValue),
    Pass(Arc<Passes>, PassHolder, Track),
}

/// Fetches objects from the download Worker, with a tester key or with the
/// signed-in account's licence.
pub struct WorkerSource {
    client: Client,
    origin: Url,
    credential: Credential,
}

impl fmt::Debug for WorkerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerSource")
            .field("origin", &self.origin.as_str())
            .field("credential", &"<redacted>")
            .finish()
    }
}

impl WorkerSource {
    /// A source for the Worker at `origin`, such as
    /// `https://buildmed-hub-worker.<subdomain>.workers.dev`.
    pub fn new(origin: &str, key: TesterKey) -> Result<Self, WorkerConfigError> {
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", key.expose()))
            .expect("a parsed tester key is a valid header value");
        authorization.set_sensitive(true);
        Self::with(origin, Credential::Key(authorization))
    }

    /// A source for the objects of `track` alone, allowed by the signed-in
    /// account's licence. Once that account signs out, it fetches no more.
    pub fn with_passes(
        origin: &str,
        passes: Arc<Passes>,
        track: Track,
    ) -> Result<Self, WorkerConfigError> {
        let holder = passes.holder();
        Self::with(origin, Credential::Pass(passes, holder, track))
    }

    fn with(origin: &str, credential: Credential) -> Result<Self, WorkerConfigError> {
        let origin = parse_origin(origin)?;
        Ok(Self {
            client: crate::net::http_client(&origin).map_err(WorkerConfigError::Tls)?,
            origin,
            credential,
        })
    }

    /// Sends one request. A pass the Worker refuses, because it ended or this
    /// PC slept, is replaced once. One that doesn't cover the object isn't.
    async fn send(&self, url: Url, offset: u64) -> Result<reqwest::Response, SourceError> {
        let mut refused = None;
        loop {
            let authorization = match &self.credential {
                Credential::Key(key) => key.clone(),
                Credential::Pass(passes, holder, track) => {
                    passes.header(track, *holder, refused.as_ref()).await?
                }
            };
            let mut request = self
                .client
                .get(url.clone())
                .header(AUTHORIZATION, authorization.clone())
                .header(
                    USER_AGENT,
                    concat!("BuildMed-Hub/", env!("CARGO_PKG_VERSION")),
                );
            if offset > 0 {
                request = request.header(RANGE, format!("bytes={offset}-"));
            }
            // reqwest's errors name the URL (origin and object key), never headers.
            let response = request.send().await.map_err(unavailable)?;
            if matches!(self.credential, Credential::Key(_)) || !marked(&response) {
                return Ok(response);
            }
            match response.status() {
                StatusCode::UNAUTHORIZED if refused.is_none() => refused = Some(authorization),
                StatusCode::UNAUTHORIZED => return Err(NoPass::NotAccepted.into()),
                StatusCode::FORBIDDEN => return Err(NoPass::NotCovered.into()),
                _ => return Ok(response),
            }
        }
    }

    /// Checks `origin` as [`WorkerSource::new`] does, without a key, so a
    /// build's configured address can be refused before anyone types one.
    pub fn check_origin(origin: &str) -> Result<(), WorkerConfigError> {
        parse_origin(origin).map(drop)
    }
}

fn parse_origin(raw: &str) -> Result<Url, WorkerConfigError> {
    let url = Url::parse(raw).map_err(|_| WorkerConfigError::Origin)?;
    // Only a literal address: a name could resolve anywhere.
    let loopback = match url.host() {
        Some(url::Host::Domain(_)) => false,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback);
    let bare = url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && !raw.contains('#')
        && !raw.contains('?');
    if scheme_ok && bare {
        Ok(url)
    } else {
        Err(WorkerConfigError::Origin)
    }
}

fn unavailable(e: impl fmt::Display) -> SourceError {
    SourceError::Unavailable(e.to_string())
}

/// Whether the Worker wrote this reply.
fn marked(response: &reqwest::Response) -> bool {
    let marker = response.headers().get(MARKER_HEADER);
    marker.is_some_and(|v| v.as_bytes() == b"1")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Source for WorkerSource {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        let url = self.origin.join(key.as_str()).map_err(unavailable)?;
        let offset = buf.len() as u64;
        let mut response = self.send(url, offset).await?;
        let status = response.status();
        if !marked(&response) {
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(SourceError::DailyQuota {
                    resume_at: quota_resume_at(now()),
                });
            }
            // Its body is never used; the bytes already held stay valid.
            return Err(SourceError::Unavailable(format!(
                "HTTP {} from Cloudflare's edge, not the Worker",
                status.as_u16()
            )));
        }
        match status {
            StatusCode::OK => {
                buf.clear();
                let total = response.content_length();
                if total.is_some_and(|t| t > limit) {
                    return Err(SourceError::TooLong { limit });
                }
                read_body(&mut response, buf, limit, total).await
            }
            StatusCode::PARTIAL_CONTENT => {
                let range = response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range);
                match range {
                    Some((start, end, total))
                        if offset > 0 && start == offset && end + 1 == total =>
                    {
                        if total > limit {
                            buf.clear();
                            return Err(SourceError::TooLong { limit });
                        }
                        read_body(&mut response, buf, limit, Some(total)).await
                    }
                    _ => {
                        buf.clear();
                        Err(SourceError::Unavailable(
                            "a range reply that doesn't continue the bytes held".into(),
                        ))
                    }
                }
            }
            _ => Err(refusal(status, error_code(response).await)),
        }
    }
}

/// Appends the body to `buf`, which then holds at most `limit` bytes, and at
/// most the `total` the reply announced. A body that stops before `total` is
/// a dropped connection: what arrived is kept. One that runs past it
/// contradicts its own headers and is dropped whole.
async fn read_body(
    response: &mut reqwest::Response,
    buf: &mut Vec<u8>,
    limit: u64,
    total: Option<u64>,
) -> Result<(), SourceError> {
    loop {
        match response.chunk().await {
            Ok(Some(bytes)) => {
                let len = buf.len() as u64 + bytes.len() as u64;
                if len > limit {
                    buf.clear();
                    return Err(SourceError::TooLong { limit });
                }
                if total.is_some_and(|t| len > t) {
                    buf.clear();
                    return Err(SourceError::Unavailable(
                        "the reply is longer than its headers say".into(),
                    ));
                }
                buf.extend_from_slice(&bytes);
            }
            Ok(None) => break,
            Err(e) => return Err(unavailable(e)),
        }
    }
    match total {
        Some(total) if (buf.len() as u64) < total => Err(SourceError::Unavailable(
            "the connection closed before the whole object arrived".into(),
        )),
        _ => Ok(()),
    }
}

/// `bytes <start>-<end>/<total>`, with every number given.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let (start, end, total) = (number(start)?, number(end)?, number(total)?);
    (start <= end && end < total).then_some((start, end, total))
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

/// The Worker's JSON `error` code, read from at most [`MAX_ERROR_BODY`] bytes.
async fn error_code(mut response: reqwest::Response) -> Option<String> {
    let mut body = Vec::new();
    while let Ok(Some(bytes)) = response.chunk().await {
        body.extend_from_slice(&bytes);
        if body.len() > MAX_ERROR_BODY {
            return None;
        }
    }
    let code = serde_json::from_slice::<ErrorBody>(&body).ok()?.error;
    let plain = code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    plain.then_some(code)
}

/// What a marked, non-success reply means (`worker/README.md`).
fn refusal(status: StatusCode, code: Option<String>) -> SourceError {
    match status.as_u16() {
        401 => SourceError::KeyRejected,
        403 => SourceError::KeyRevoked,
        404 => SourceError::NotFound,
        416 => SourceError::RangeNotSatisfiable,
        // `storage_unavailable`, and any other server error or 429.
        429 | 500..=599 => SourceError::Unavailable(format!(
            "HTTP {} ({})",
            status.as_u16(),
            code.as_deref().unwrap_or("no code")
        )),
        status => SourceError::Refused { status, code },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_is_parsed_strictly() {
        assert_eq!(parse_content_range("bytes 5-9/10"), Some((5, 9, 10)));
        for bad in [
            "bytes 5-9/*",
            "bytes */10",
            "bytes 9-5/10",
            "bytes 5-10/10",
            "bytes -5-9/10",
            "bytes 5-9/10 ",
            "items 5-9/10",
            "bytes +5-9/10",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }
}
