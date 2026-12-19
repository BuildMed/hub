//! Downloading a release into staging (#11; ADR 0002, ADR 0003, ADR 0004).
//!
//! [`stage`] takes a release that [`Trust::accept`](crate::trust::Trust::accept)
//! passed, fetches its build descriptor and the chunks staging lacks from a
//! [`Source`], checks every one against the signed metadata, and assembles
//! the files in the product's staging folder. Activating the staged build is
//! #12's job.
//!
//! - **Checks:** the descriptor must match the record's digest and size; each
//!   chunk's encoded length, decoded length and BLAKE3 digest must match the
//!   descriptor, decoding writes at most the declared length with at most a
//!   4 MiB zstd window; each finished file is hashed whole. Nothing is used
//!   before it passes.
//! - **Resuming:** what staging holds is re-checked on every run and kept
//!   where it matches, so an interrupted download fetches only what is
//!   missing. A partly fetched object resumes with a range. A bad object is
//!   fetched again, up to [`Options::retries`] times, and never used.
//! - **Progress** goes out on an event channel in batches at most every
//!   [`Options::progress_interval`]. The UI only listens; the engine moves
//!   every byte (ADR 0001).
//! - **Pausing:** Cloudflare's daily quota ends the run with
//!   [`DownloadError::DailyQuota`]; call [`stage`] again after `resume_at`.
//!   Dropping the future cancels the download; the next run resumes it.

mod chunk;
mod key;
mod source;
mod staging;
#[cfg(not(target_family = "wasm"))]
mod worker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::descriptor::BuildDescriptor;
use crate::error::DocumentError;
use crate::record::ReleaseRecord;
use crate::trust::AcceptedRelease;
use chunk::{Expect, Mismatch, check};
use staging::{Job, Staging};

pub use chunk::MAX_WINDOW_LOG;
pub use key::{InvalidTesterKey, TesterKey};
pub use source::{
    FolderSource, InvalidObjectKey, MAX_OBJECT_KEY_LEN, ObjectKey, Source, SourceError,
    quota_resume_at,
};
#[cfg(not(target_family = "wasm"))]
pub use worker::{MARKER_HEADER, WorkerConfigError, WorkerSource};

/// How a download behaves. The defaults suit the Worker.
#[derive(Debug, Clone)]
pub struct Options {
    /// Objects fetched at once (at least 1).
    pub concurrency: usize,
    /// How many times one object is fetched again after a failed attempt (a
    /// dropped connection, an edge error, or bytes that fail their check)
    /// before the download gives up.
    pub retries: u32,
    /// The wait before the first retry; it doubles each time, up to `max_backoff`.
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// The least time between two progress events, apart from phase changes.
    pub progress_interval: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            concurrency: 4,
            retries: 5,
            backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            progress_interval: Duration::from_millis(250),
        }
    }
}

/// What a download is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Checking what staging already holds.
    Checking,
    Downloading,
    /// Checking each file whole and moving it into place.
    Finishing,
    Done,
}

/// A download's progress. Byte counts are of the build's decoded files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Bytes of the build in place and checked, including those already
    /// staged by an earlier run.
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Bytes received from the source in this run (encoded, as sent).
    pub downloaded_bytes: u64,
}

/// What the engine tells the UI while it downloads. Events are sent with
/// `try_send`: a full channel drops one, and a later one supersedes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Progress(Progress),
    /// Cloudflare's daily quota is used up until `resume_at` (Unix seconds).
    Paused {
        resume_at: u64,
    },
}

/// Why a download stopped. No variant ever holds a tester key.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DownloadError {
    /// The source refused in a way retrying won't change (no such object, the
    /// key was rejected or revoked).
    #[error("{key}: {error}")]
    Source { key: ObjectKey, error: SourceError },
    #[error("today's download quota is used up; downloads resume at {resume_at} (Unix time)")]
    DailyQuota { resume_at: u64 },
    /// Every fetch of the object failed its check.
    #[error("{key} failed its check every time it was fetched")]
    Corrupt { key: ObjectKey },
    /// The source stayed unavailable through every retry.
    #[error("{key} couldn't be fetched: {error}")]
    Unavailable { key: ObjectKey, error: SourceError },
    #[error("the build descriptor is invalid: {0}")]
    Descriptor(DocumentError),
    /// Every chunk checked out but the whole file didn't: the descriptor
    /// contradicts itself.
    #[error("{path}: its chunks don't make up the file the descriptor describes")]
    FileMismatch { path: String },
    #[error("staging has a link or an unexpected entry at {path:?}")]
    UnsafeStaging { path: PathBuf },
    #[error("{path:?}: {message}")]
    Io { path: PathBuf, message: String },
}

/// A build assembled and checked in staging, ready for #12 to activate.
///
/// When [`stage`] returned, `build_root` held exactly the descriptor's files,
/// each checked whole against its length and BLAKE3 digest. The Library is
/// writable by any local user, so whoever activates it checks again.
#[derive(Debug, Clone)]
pub struct StagedBuild {
    dir: PathBuf,
    build_root: PathBuf,
    record: ReleaseRecord,
    descriptor: BuildDescriptor,
    descriptor_bytes: Vec<u8>,
}

impl StagedBuild {
    /// This build's staging folder, `<staging>/<descriptor BLAKE3>`, to remove
    /// once the build is activated.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The folder holding the build's files at their descriptor paths.
    pub fn build_root(&self) -> &Path {
        &self.build_root
    }

    pub fn record(&self) -> &ReleaseRecord {
        &self.record
    }

    pub fn descriptor(&self) -> &BuildDescriptor {
        &self.descriptor
    }

    /// The descriptor's exact bytes, for the build's `.hub\descriptor.json`.
    pub fn descriptor_bytes(&self) -> &[u8] {
        &self.descriptor_bytes
    }
}

/// Downloads `release` into `staging` (the product's `staging` folder) from
/// `source`, resuming whatever an earlier run left there.
pub async fn stage<S: Source + 'static>(
    source: Arc<S>,
    release: &AcceptedRelease,
    staging: &Path,
    options: &Options,
    events: Option<mpsc::Sender<Event>>,
) -> Result<StagedBuild, DownloadError> {
    let record = release.record().clone();
    let reference = record.descriptor();
    let mut report = Reporter::new(events, options.progress_interval);

    let root = staging.to_owned();
    let digest = reference.blake3();
    let staging = Arc::new(blocking(move || Staging::open(&root, digest)).await?);

    let expect = Expect::Descriptor {
        size: reference.size(),
        blake3: reference.blake3(),
    };
    let saved = {
        let (staging, expect) = (staging.clone(), expect.clone());
        blocking(move || staging.read_descriptor(&expect)).await?
    };
    let descriptor_bytes = match saved {
        Some(bytes) => bytes,
        None => {
            let key = ObjectKey::descriptor(digest);
            let (bytes, fetched) = fetch_checked(&*source, &staging, &key, expect, options)
                .await
                .inspect_err(|e| report.stopped(e))?;
            report.downloaded(fetched);
            let (s, b) = (staging.clone(), bytes.clone());
            blocking(move || s.write_descriptor(&b)).await?;
            bytes
        }
    };
    let descriptor =
        Arc::new(BuildDescriptor::parse(&descriptor_bytes).map_err(DownloadError::Descriptor)?);
    report.state.total_bytes = descriptor.total_length();
    report.phase(Phase::Checking);

    let plan = {
        let (s, d) = (staging.clone(), descriptor.clone());
        blocking(move || s.plan(&d)).await?
    };
    report.state.done_bytes = plan.done_bytes;
    report.phase(Phase::Downloading);

    let mut jobs = plan.jobs.into_iter();
    let mut running = JoinSet::new();
    loop {
        while running.len() < options.concurrency.max(1) {
            let Some(job) = jobs.next() else { break };
            running.spawn(run_job(
                source.clone(),
                staging.clone(),
                job,
                options.clone(),
            ));
        }
        let Some(joined) = running.join_next().await else {
            break;
        };
        match joined.map_err(|e| task_failed(staging.dir(), e))? {
            Ok(done) => report.add(done.placed, done.fetched),
            Err(e) => {
                running.abort_all();
                report.stopped(&e);
                return Err(e);
            }
        }
    }

    report.phase(Phase::Finishing);
    {
        let (s, d) = (staging.clone(), descriptor.clone());
        let unfinished = plan.unfinished;
        blocking(move || s.finish(&d, &unfinished)).await?;
    }
    report.phase(Phase::Done);

    Ok(StagedBuild {
        dir: staging.dir().to_owned(),
        build_root: staging.build_root(),
        record,
        descriptor: Arc::unwrap_or_clone(descriptor),
        descriptor_bytes,
    })
}

struct JobDone {
    /// Decoded bytes written, counting every place the chunk went.
    placed: u64,
    /// Bytes received from the source.
    fetched: u64,
}

async fn run_job<S: Source>(
    source: Arc<S>,
    staging: Arc<Staging>,
    job: Job,
    options: Options,
) -> Result<JobDone, DownloadError> {
    let key = ObjectKey::chunk(job.chunk.blake3());
    let expect = Expect::Chunk(job.chunk.clone());
    let (decoded, fetched) = fetch_checked(&*source, &staging, &key, expect, &options).await?;
    let placed = job.chunk.length() * job.targets.len() as u64;
    blocking(move || staging.write_chunk(&job.targets, &decoded)).await?;
    Ok(JobDone { placed, fetched })
}

/// Fetches one object until it passes its check, and returns its decoded
/// bytes and how many bytes were received.
async fn fetch_checked<S: Source>(
    source: &S,
    staging: &Arc<Staging>,
    key: &ObjectKey,
    expect: Expect,
    options: &Options,
) -> Result<(Vec<u8>, u64), DownloadError> {
    let limit = expect.stored_len();
    let name = key.as_str().replace('/', "-");
    let mut buf = {
        let (s, n) = (staging.clone(), name.clone());
        blocking(move || s.load_partial(&n, limit)).await?
    };
    let mut fetched = 0u64;
    let mut failures = 0u32;
    loop {
        let before = buf.len();
        let result = source.fetch(key, &mut buf, limit).await;
        fetched += if buf.len() >= before {
            (buf.len() - before) as u64
        } else {
            buf.len() as u64
        };
        let error = match result {
            Ok(()) => {
                let stored = std::mem::take(&mut buf);
                let e = expect.clone();
                let checked = blocking(move || Ok(check(&e, stored))).await?;
                let (s, n) = (staging.clone(), name.clone());
                blocking(move || s.drop_partial(&n)).await?;
                match checked {
                    Ok(decoded) => return Ok((decoded, fetched)),
                    Err(Mismatch) => None,
                }
            }
            Err(SourceError::DailyQuota { resume_at }) => {
                save_partial(staging, &name, &buf, limit).await?;
                return Err(DownloadError::DailyQuota { resume_at });
            }
            Err(e @ SourceError::Unavailable(_)) => {
                save_partial(staging, &name, &buf, limit).await?;
                Some(e)
            }
            Err(e @ (SourceError::TooLong { .. } | SourceError::RangeNotSatisfiable)) => {
                buf.clear();
                let (s, n) = (staging.clone(), name.clone());
                blocking(move || s.drop_partial(&n)).await?;
                // Longer than signed is a bad object, like a failed check.
                (e == SourceError::RangeNotSatisfiable).then_some(e)
            }
            Err(error) => {
                save_partial(staging, &name, &buf, limit).await?;
                return Err(DownloadError::Source {
                    key: key.clone(),
                    error,
                });
            }
        };
        failures += 1;
        if failures > options.retries {
            return Err(match error {
                None => DownloadError::Corrupt { key: key.clone() },
                Some(error) => DownloadError::Unavailable {
                    key: key.clone(),
                    error,
                },
            });
        }
        tokio::time::sleep(backoff(options, failures)).await;
    }
}

async fn save_partial(
    staging: &Arc<Staging>,
    name: &str,
    buf: &[u8],
    limit: u64,
) -> Result<(), DownloadError> {
    // A whole object that failed for another reason is fetched again whole.
    let keep = if (buf.len() as u64) < limit {
        buf.to_vec()
    } else {
        Vec::new()
    };
    let (s, n) = (staging.clone(), name.to_owned());
    blocking(move || s.save_partial(&n, &keep)).await
}

/// The wait before retry number `failures` (from 1): `backoff` doubling, capped.
fn backoff(options: &Options, failures: u32) -> Duration {
    let factor = 1u32 << (failures - 1).min(16);
    options
        .backoff
        .saturating_mul(factor)
        .min(options.max_backoff)
}

/// Runs blocking file work off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, DownloadError> + Send + 'static,
) -> Result<T, DownloadError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| task_failed(Path::new(""), e))?
}

fn task_failed(path: &Path, e: tokio::task::JoinError) -> DownloadError {
    DownloadError::Io {
        path: path.to_owned(),
        message: format!("a download task failed: {e}"),
    }
}

/// Sends progress in batches: on each phase change, then at most once per
/// interval.
struct Reporter {
    events: Option<mpsc::Sender<Event>>,
    interval: Duration,
    last: Option<Instant>,
    state: Progress,
}

impl Reporter {
    fn new(events: Option<mpsc::Sender<Event>>, interval: Duration) -> Self {
        Self {
            events,
            interval,
            last: None,
            state: Progress {
                phase: Phase::Checking,
                done_bytes: 0,
                total_bytes: 0,
                downloaded_bytes: 0,
            },
        }
    }

    fn send(&self, event: Event) {
        if let Some(events) = &self.events {
            let _ = events.try_send(event);
        }
    }

    fn emit(&mut self) {
        self.last = Some(Instant::now());
        self.send(Event::Progress(self.state));
    }

    fn phase(&mut self, phase: Phase) {
        self.state.phase = phase;
        self.emit();
    }

    fn downloaded(&mut self, bytes: u64) {
        self.state.downloaded_bytes += bytes;
    }

    fn add(&mut self, placed: u64, fetched: u64) {
        self.state.done_bytes += placed;
        self.state.downloaded_bytes += fetched;
        if self.last.is_none_or(|t| t.elapsed() >= self.interval) {
            self.emit();
        }
    }

    fn stopped(&mut self, error: &DownloadError) {
        if let DownloadError::DailyQuota { resume_at } = error {
            self.send(Event::Paused {
                resume_at: *resume_at,
            });
        }
    }
}
