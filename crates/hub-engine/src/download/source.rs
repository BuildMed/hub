//! Where stored objects come from: one seam for a local folder and the Worker.

use std::fmt;
use std::future::Future;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::digest::Blake3Digest;

/// The longest object key, as the Worker allows (`worker/src/http.rs`).
pub const MAX_OBJECT_KEY_LEN: usize = 1024;

/// The key of a stored object: `/`-separated segments of `A-Z a-z 0-9 . _ -`,
/// the Worker's object key format (`worker/README.md`), with no `.` or `..`
/// segment, so it maps safely onto a folder too.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ObjectKey(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("not a valid object key")]
pub struct InvalidObjectKey;

impl ObjectKey {
    pub fn parse(raw: &str) -> Result<Self, InvalidObjectKey> {
        let ok_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        let ok = !raw.is_empty()
            && raw.len() <= MAX_OBJECT_KEY_LEN
            && raw
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != ".." && s.chars().all(ok_char));
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(InvalidObjectKey)
        }
    }

    /// Where a chunk is stored: keyed by its decoded BLAKE3 digest (ADR 0002).
    pub fn chunk(digest: Blake3Digest) -> Self {
        Self(format!("chunks/{digest}"))
    }

    /// Where a build descriptor is stored: keyed by its BLAKE3 digest.
    pub fn descriptor(digest: Blake3Digest) -> Self {
        Self(format!("descriptors/{digest}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjectKey({})", self.0)
    }
}

/// Why a source couldn't deliver an object. No variant ever holds a tester key.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SourceError {
    #[error("the object doesn't exist")]
    NotFound,
    /// No key, or one that was never issued: ask the tester for a key.
    #[error("the download service doesn't recognise this tester key")]
    KeyRejected,
    #[error("this tester key was revoked")]
    KeyRevoked,
    /// The signed-in account may not download this, or can't be asked about it.
    #[cfg(not(target_family = "wasm"))]
    #[error("no download pass: {0}")]
    NoPass(#[from] super::pass::NoPass),
    /// Cloudflare's daily request quota is used up (error 1027). Downloads
    /// pause until `resume_at` (Unix seconds), just after 00:00 UTC.
    #[error("today's download quota is used up; downloads resume at {resume_at} (Unix time)")]
    DailyQuota { resume_at: u64 },
    /// The range asked for starts past the end: restart from the beginning.
    #[error("the requested range isn't in the object")]
    RangeNotSatisfiable,
    #[error("the object is longer than the {limit} bytes expected")]
    TooLong { limit: u64 },
    /// A refusal that retrying won't change.
    #[error("the download service refused the request (HTTP {status}, {code:?})")]
    Refused { status: u16, code: Option<String> },
    /// Worth retrying with backoff: a dropped connection, a timeout, an edge
    /// error, or the Worker's `storage_unavailable`.
    #[error("the download service is unavailable: {0}")]
    Unavailable(String),
}

/// A place objects are fetched from: a local folder or the Worker.
///
/// `fetch` appends the object's bytes to `buf`, resuming after the
/// `buf.len()` bytes already there when it can. It may instead clear `buf`
/// and start again; it never leaves anything in `buf` that isn't a prefix of
/// the object. On success `buf` holds the whole object. On failure `buf`
/// holds a prefix of it, possibly empty, to resume from. An object longer
/// than `limit` bytes is [`SourceError::TooLong`]. Nothing a source returns
/// is trusted: the engine checks every byte against the signed metadata.
pub trait Source: Send + Sync {
    fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// Objects as files under a local folder: `<root>/<key>`, for example a
/// publisher's output folder (#10). A test and development source: it
/// follows links, so point it only at a folder you control.
#[derive(Debug, Clone)]
pub struct FolderSource {
    root: PathBuf,
}

impl FolderSource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &ObjectKey) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(key.segments());
        path
    }
}

impl Source for FolderSource {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        let path = self.path(key);
        let bytes = tokio::task::spawn_blocking(move || read_bounded(&path, limit))
            .await
            .map_err(|e| SourceError::Unavailable(e.to_string()))??;
        // Local reads are cheap: always start again rather than resume.
        *buf = bytes;
        Ok(())
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, SourceError> {
    let file = std::fs::File::open(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => SourceError::NotFound,
        _ => SourceError::Unavailable(e.to_string()),
    })?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| SourceError::Unavailable(e.to_string()))?;
    if bytes.len() as u64 > limit {
        return Err(SourceError::TooLong { limit });
    }
    Ok(bytes)
}

/// When to resume after Cloudflare's daily quota error, from Unix time `now`:
/// one minute after 00:00 UTC. The quota resets at midnight, so a 429 seen
/// in the first minute after it is the reset lagging and waits only for
/// 00:01 that day; any other waits for the next midnight.
pub fn quota_resume_at(now: u64) -> u64 {
    const DAY: u64 = 86_400;
    const GRACE: u64 = 60;
    let midnight = now - now % DAY;
    if now - midnight < GRACE {
        midnight + GRACE
    } else {
        midnight + DAY + GRACE
    }
}
