//! The download Worker as a [`Source`] (ADR 0003; `worker/README.md`, "What a
//! client sees"; #42).
//!
//! - Every reply the Worker writes carries `buildmed-hub-worker: 1`. A reply
//!   without it came from Cloudflare's edge and its body is never used. A 429
//!   without it is the daily quota (error 1027): [`SourceError::DailyQuota`].
//! - Resuming sends `Range: bytes=<n>-` and checks `Content-Range` before
//!   splicing anything onto the bytes already held.
//! - The tester key goes only in the `Authorization` header, marked sensitive,
//!   to the one configured origin: redirects are never followed, and the
//!   origin must be HTTPS (or plain HTTP on a literal loopback address such
//!   as `127.0.0.1`, for a local `wrangler dev` and tests; never a name like
//!   `localhost`, whose resolution isn't pinned).
//! - TLS is rustls on the `ring` provider with the OS certificate store
//!   (`rustls-platform-verifier`), never bundled roots (`docs/decisions.md`).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, HeaderValue, RANGE, USER_AGENT};
use reqwest::{Client, StatusCode, Url, redirect};
use rustls_platform_verifier::BuilderVerifierExt;
use serde::Deserialize;
use thiserror::Error;

use super::key::TesterKey;
use super::source::{ObjectKey, Source, SourceError, quota_resume_at};

/// The header every reply written by the Worker carries.
pub const MARKER_HEADER: &str = "buildmed-hub-worker";
/// The most of an error body read, to find its JSON `error` code.
const MAX_ERROR_BODY: usize = 4096;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest wait for any bytes of a reply before the attempt is retried.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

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

/// Fetches objects from the download Worker with a tester key.
pub struct WorkerSource {
    client: Client,
    origin: Url,
    authorization: HeaderValue,
}

impl fmt::Debug for WorkerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerSource")
            .field("origin", &self.origin.as_str())
            .field("authorization", &"<redacted>")
            .finish()
    }
}

impl WorkerSource {
    /// A source for the Worker at `origin`, such as
    /// `https://buildmed-hub-worker.<subdomain>.workers.dev`.
    pub fn new(origin: &str, key: TesterKey) -> Result<Self, WorkerConfigError> {
        let origin = parse_origin(origin)?;
        let client = http_client(&origin)?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", key.expose()))
            .expect("a parsed tester key is a valid header value");
        authorization.set_sensitive(true);
        Ok(Self {
            client,
            origin,
            authorization,
        })
    }

    /// Checks `origin` as [`WorkerSource::new`] does, without a key, so a
    /// build's configured address can be refused before anyone types one.
    pub fn check_origin(origin: &str) -> Result<(), WorkerConfigError> {
        parse_origin(origin).map(drop)
    }
}

/// Both the download Worker and account API carry credentials.
pub(crate) fn http_client(origin: &Url) -> Result<Client, WorkerConfigError> {
    let loopback = origin.scheme() == "http";
    // rustls deprecates ring's provider only for lacking post-quantum key
    // exchange. aws-lc-rs has it, at the cost of a large C build; moving
    // to it is a follow-up. Integrity never rests on TLS (ADR 0003).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| WorkerConfigError::Tls(e.to_string()))?
        .with_platform_verifier()
        .map_err(|e| WorkerConfigError::Tls(e.to_string()))?
        .with_no_client_auth();
    let mut builder = Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .https_only(!loopback);
    if loopback {
        // A proxy from the environment would see a plain-HTTP key.
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| WorkerConfigError::Tls(e.to_string()))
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
        let mut request = self
            .client
            .get(url)
            .header(AUTHORIZATION, self.authorization.clone())
            .header(
                USER_AGENT,
                concat!("BuildMed-Hub/", env!("CARGO_PKG_VERSION")),
            );
        if offset > 0 {
            request = request.header(RANGE, format!("bytes={offset}-"));
        }
        // reqwest's errors name the URL (origin and object key), never headers.
        let mut response = request.send().await.map_err(unavailable)?;
        let status = response.status();
        let marked = response
            .headers()
            .get(MARKER_HEADER)
            .is_some_and(|v| v.as_bytes() == b"1");
        if !marked {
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
