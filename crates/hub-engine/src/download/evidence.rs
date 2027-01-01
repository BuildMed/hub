//! Fetching a release's signed evidence and its build descriptor from a
//! [`Source`], before anything is installed (#18).
//!
//! The evidence is ADR 0005's set: roots `1..n`, the key authorisation and the
//! release record. The object keys mirror a build's `.hub\` folder:
//!
//! ```text
//! roots/<version>.json, roots/<version>.sig            every root version, from 1
//! releases/<product>/<channel>/<os>-<arch>/release.json  the current record (hub-publish)
//! releases/<product>/<channel>/<os>-<arch>/release.sig
//! releases/<product>/<channel>/<os>-<arch>/key-auth.json the release key's authorisation
//! releases/<product>/<channel>/<os>-<arch>/key-auth.sig
//! ```
//!
//! `hub-publish` writes the record today; where the roots and key
//! authorisations are uploaded is settled with the real keys (#16, #17), and
//! these keys follow it. Nothing fetched here is trusted: the caller passes
//! the evidence to [`Trust::accept`](crate::trust::Trust::accept), and
//! [`fetch_descriptor`] checks the descriptor against the accepted record.

use std::collections::BTreeSet;

use crate::descriptor::BuildDescriptor;
use crate::digest::Blake3Digest;
use crate::record::{Arch, MAX_RECORD_LEN, Os, ReleaseRecord};
use crate::trust::documents::MAX_TRUST_DOC_LEN;
use crate::trust::sig::MAX_SIGNATURE_FILE_LEN;
use crate::trust::state::MAX_ROOTS;
use crate::trust::{AcceptedRelease, Evidence, Signed};

use super::{DownloadError, ObjectKey, Options, Reuse, Source, SourceError, backoff};

pub use crate::trust::Track;

impl Track {
    /// The track a release record is for.
    pub fn of(record: &ReleaseRecord) -> Self {
        Self {
            product: record.product().clone(),
            channel: record.channel().clone(),
            os: record.os(),
            arch: record.arch(),
        }
    }

    /// The channel and platform, such as `stable/windows-x86_64`.
    pub fn name(&self) -> String {
        format!(
            "{}/{}-{}",
            self.channel,
            os_name(self.os),
            arch_name(self.arch)
        )
    }

    /// The folder of object keys holding this track's record and key authorisation.
    pub fn prefix(&self) -> String {
        format!("releases/{}/{}", self.product, self.name())
    }
}

fn os_name(os: Os) -> &'static str {
    match os {
        Os::Windows => "windows",
        Os::Macos => "macos",
        Os::Linux => "linux",
    }
}

fn arch_name(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86_64",
        Arch::Aarch64 => "aarch64",
    }
}

/// Why [`fetch_evidence`] stopped, with the roots it had fetched by then.
///
/// Pass `roots` to [`Trust::learn_roots`](crate::trust::Trust::learn_roots)
/// before giving up: a revocation in a newer root must be learnt even when
/// the rest of the evidence can't be fetched (ADR 0005, "Its roots are
/// verified and saved before the key authorisation or the record").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceError {
    pub error: DownloadError,
    pub roots: Vec<Signed>,
}

/// Fetches `track`'s evidence: every root from version 1 until the source has
/// no next root JSON (at most [`MAX_ROOTS`]), then the key authorisation and
/// the record. A root whose JSON exists but whose signature doesn't is an
/// error, not the end of the history. Unavailable fetches are retried as
/// [`Options`] says. Cancellation interrupts a pending request and returns
/// the complete roots fetched so far.
pub async fn fetch_evidence<S: Source>(
    source: &S,
    track: &Track,
    options: &Options,
) -> Result<Evidence, EvidenceError> {
    let mut roots = Vec::new();
    let failed = |error, roots: Vec<Signed>| EvidenceError { error, roots };
    for version in 1..=MAX_ROOTS {
        let json = ObjectKey::parse(&format!("roots/{version}.json")).expect("a valid object key");
        let bytes = match fetch_object(source, &json, MAX_TRUST_DOC_LEN as u64, options).await {
            Ok(bytes) => bytes,
            Err(DownloadError::Source {
                error: SourceError::NotFound,
                ..
            }) if version > 1 => break,
            Err(e) => return Err(failed(e, roots)),
        };
        let sig = ObjectKey::parse(&format!("roots/{version}.sig")).expect("a valid object key");
        match fetch_object(source, &sig, MAX_SIGNATURE_FILE_LEN as u64, options).await {
            Ok(signature) => roots.push(Signed { bytes, signature }),
            Err(e) => return Err(failed(e, roots)),
        }
    }
    let prefix = track.prefix();
    let key_auth = match fetch_signed(
        source,
        &format!("{prefix}/key-auth"),
        MAX_TRUST_DOC_LEN,
        options,
    )
    .await
    {
        Ok(signed) => signed,
        Err(e) => return Err(failed(e, roots)),
    };
    let record = match fetch_signed(
        source,
        &format!("{prefix}/release"),
        MAX_RECORD_LEN,
        options,
    )
    .await
    {
        Ok(signed) => signed,
        Err(e) => return Err(failed(e, roots)),
    };
    Ok(Evidence {
        roots,
        key_auth,
        record,
    })
}

/// Fetches the accepted release's build descriptor and checks it against the
/// record's digest and size before parsing it. Returns its exact bytes too.
pub async fn fetch_descriptor<S: Source>(
    source: &S,
    release: &AcceptedRelease,
    options: &Options,
) -> Result<(BuildDescriptor, Vec<u8>), DownloadError> {
    let reference = release.record().descriptor();
    let key = ObjectKey::descriptor(reference.blake3());
    let bytes = fetch_object(source, &key, reference.size(), options).await?;
    let digest = Blake3Digest::from(*blake3::hash(&bytes).as_bytes());
    if bytes.len() as u64 != reference.size() || digest != reference.blake3() {
        return Err(DownloadError::Corrupt { key });
    }
    let descriptor = BuildDescriptor::parse(&bytes).map_err(DownloadError::Descriptor)?;
    Ok((descriptor, bytes))
}

/// What an install downloads: each distinct chunk once, as stored, apart from
/// those `reuse` has.
pub fn download_size(descriptor: &BuildDescriptor, reuse: Option<&Reuse>) -> u64 {
    let mut seen = BTreeSet::new();
    descriptor
        .files()
        .iter()
        .flat_map(|f| f.chunks())
        .filter(|c| seen.insert(c.blake3()) && !reuse.is_some_and(|r| r.has(c)))
        .map(|c| c.encoded_length())
        .sum()
}

async fn fetch_signed<S: Source>(
    source: &S,
    base: &str,
    limit: usize,
    options: &Options,
) -> Result<Signed, DownloadError> {
    // Built from IDs in the narrow ID alphabet and fixed names, so always valid.
    let key = |ext: &str| ObjectKey::parse(&format!("{base}.{ext}")).expect("a valid object key");
    let bytes = fetch_object(source, &key("json"), limit as u64, options).await?;
    let signature =
        fetch_object(source, &key("sig"), MAX_SIGNATURE_FILE_LEN as u64, options).await?;
    Ok(Signed { bytes, signature })
}

/// Fetches one whole object of at most `limit` bytes, retrying only while the
/// source is unavailable.
async fn fetch_object<S: Source>(
    source: &S,
    key: &ObjectKey,
    limit: u64,
    options: &Options,
) -> Result<Vec<u8>, DownloadError> {
    let mut buf = Vec::new();
    let mut failures = 0;
    loop {
        let result = tokio::select! {
            biased;
            () = options.cancel.cancelled() => return Err(DownloadError::Cancelled),
            result = source.fetch(key, &mut buf, limit) => result,
        };
        let error = match result {
            Ok(()) => return Ok(buf),
            Err(SourceError::DailyQuota { resume_at }) => {
                return Err(DownloadError::DailyQuota { resume_at });
            }
            Err(SourceError::RangeNotSatisfiable) => {
                buf.clear();
                SourceError::RangeNotSatisfiable
            }
            Err(e @ SourceError::Unavailable(_)) => e,
            Err(error) => {
                return Err(DownloadError::Source {
                    key: key.clone(),
                    error,
                });
            }
        };
        failures += 1;
        if failures > options.retries {
            return Err(DownloadError::Unavailable {
                key: key.clone(),
                error,
            });
        }
        tokio::select! {
            () = tokio::time::sleep(backoff(options, failures)) => {}
            () = options.cancel.cancelled() => return Err(DownloadError::Cancelled),
        }
    }
}
