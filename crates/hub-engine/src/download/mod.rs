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
//!   To stop a download, call [`Cancel::cancel`] on [`Options::cancel`]:
//!   fetches stop at once, file work in progress finishes, and [`stage`]
//!   returns [`DownloadError::Cancelled`] only once nothing is left writing
//!   to staging. Dropping the future instead may leave one blocking file
//!   operation finishing in the background. Either way the next run resumes.

mod chunk;
mod evidence;
mod key;
#[cfg(not(target_family = "wasm"))]
mod pass;
mod reuse;
mod source;
mod staging;
#[cfg(not(target_family = "wasm"))]
mod worker;

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;

use crate::descriptor::BuildDescriptor;
use crate::error::DocumentError;
use crate::record::ReleaseRecord;
use crate::trust::AcceptedRelease;
use chunk::{Expect, Mismatch, check};
use staging::{Job, Staging};

pub use chunk::{MAX_WINDOW_LOG, decode_chunk};
pub use evidence::{EvidenceError, Track, download_size, fetch_descriptor, fetch_evidence};
pub use key::{InvalidTesterKey, TesterKey};
#[cfg(not(target_family = "wasm"))]
pub use pass::{DownloadPass, NoPass, PassError, PassSource, Passes};
pub use reuse::Reuse;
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
    /// Stops the download cleanly when cancelled.
    pub cancel: Cancel,
    /// An installed build whose matching chunks are copied, not fetched.
    pub reuse: Option<Reuse>,
}

/// A handle that stops a download. Clones share one state.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelState>);

#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    notify: Notify,
}

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancel({})", self.is_cancelled())
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        self.0.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Completes once cancelled.
    pub(crate) async fn cancelled(&self) {
        loop {
            let mut notified = pin!(self.0.notify.notified());
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            concurrency: 4,
            retries: 5,
            backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            progress_interval: Duration::from_millis(250),
            cancel: Cancel::default(),
            reuse: None,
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
/// `try_send`: a full channel drops one, and a later one supersedes it. The
/// outcome itself (done, paused, failed) is [`stage`]'s return value.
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
    /// [`Options::cancel`] was cancelled; nothing is left writing to staging.
    #[error("the download was cancelled")]
    Cancelled,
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
            let (bytes, fetched) =
                fetch_checked(&*source, &staging, &key, expect, options, &options.cancel)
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
    check_cancel(options)?;

    let plan = {
        let (s, d) = (staging.clone(), descriptor.clone());
        blocking(move || s.plan(&d)).await?
    };
    run_plan(source, &staging, &descriptor, plan, 0, options, &mut report).await?;

    Ok(StagedBuild {
        dir: staging.dir().to_owned(),
        build_root: staging.build_root(),
        record,
        descriptor: Arc::unwrap_or_clone(descriptor),
        descriptor_bytes,
    })
}

/// An already-authenticated build descriptor, passed to [`stage_subset`].
pub(crate) struct VerifiedDescriptor {
    pub(crate) descriptor: Arc<BuildDescriptor>,
    pub(crate) bytes: Vec<u8>,
    pub(crate) digest: crate::digest::Blake3Digest,
}

/// Output of [`stage_subset`]: the repaired files assembled in staging.
pub(crate) struct StagedSubset {
    pub(crate) downloaded_bytes: u64,
}

/// Stages only the descriptor file indices in `subset` into `staging`,
/// salvaging any verified chunks from `existing` (read-only handles to
/// damaged installed files) and fetching only the remaining chunks from
/// `source`. Reuses [`stage`]'s concurrency, retries, range resume, bounded
/// zstd decoding, quota pause, cancellation and progress events (#21).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stage_subset<S: Source + 'static>(
    source: Arc<S>,
    verified: VerifiedDescriptor,
    staging_root: &Path,
    subset: Vec<usize>,
    existing: HashMap<usize, File>,
    already_done_bytes: u64,
    options: &Options,
    events: Option<mpsc::Sender<Event>>,
) -> Result<StagedSubset, DownloadError> {
    let VerifiedDescriptor {
        descriptor,
        bytes: descriptor_bytes,
        digest: descriptor_digest,
    } = verified;
    let mut report = Reporter::new(events, options.progress_interval);
    report.state.total_bytes = descriptor.total_length();
    report.state.done_bytes = already_done_bytes;

    let root = staging_root.to_owned();
    let staging = Arc::new(blocking(move || Staging::open(&root, descriptor_digest)).await?);
    let expect = Expect::Descriptor {
        size: descriptor_bytes.len() as u64,
        blake3: descriptor_digest,
    };
    let saved = {
        let (s, e) = (staging.clone(), expect);
        blocking(move || s.read_descriptor(&e)).await?
    };
    if saved.is_none() {
        let (s, b) = (staging.clone(), descriptor_bytes);
        blocking(move || s.write_descriptor(&b)).await?;
    }
    check_cancel(options)?;

    let plan = {
        let (s, d) = (staging.clone(), descriptor.clone());
        blocking(move || s.plan_subset(&d, &subset, existing)).await?
    };
    run_plan(
        source,
        &staging,
        &descriptor,
        plan,
        already_done_bytes,
        options,
        &mut report,
    )
    .await?;

    Ok(StagedSubset {
        downloaded_bytes: report.state.downloaded_bytes,
    })
}

async fn run_plan<S: Source + 'static>(
    source: Arc<S>,
    staging: &Arc<Staging>,
    descriptor: &Arc<BuildDescriptor>,
    plan: staging::Plan,
    base_done_bytes: u64,
    options: &Options,
    report: &mut Reporter,
) -> Result<(), DownloadError> {
    report.state.done_bytes = base_done_bytes.saturating_add(plan.done_bytes);
    report.phase(Phase::Downloading);

    // Jobs stop on `stop`: set when the caller cancels or a job fails. Every
    // job is then awaited, so no file work outlives this call.
    let stop = Cancel::default();
    let mut first_error = None;
    let mut jobs = plan.jobs.into_iter();
    let mut running = JoinSet::new();
    loop {
        while first_error.is_none() && running.len() < options.concurrency.max(1) {
            let Some(job) = jobs.next() else { break };
            running.spawn(run_job(
                source.clone(),
                staging.clone(),
                job,
                options.clone(),
                stop.clone(),
            ));
        }
        let joined = tokio::select! {
            joined = running.join_next() => joined,
            () = options.cancel.cancelled(), if first_error.is_none() => {
                stop.cancel();
                first_error = Some(DownloadError::Cancelled);
                continue;
            }
        };
        let Some(joined) = joined else { break };
        match joined.map_err(|e| task_failed(staging.dir(), e)) {
            Ok(Ok(done)) => report.add(done.placed, done.fetched),
            Ok(Err(e)) | Err(e) => {
                if first_error.is_none() {
                    stop.cancel();
                    first_error = Some(e);
                }
            }
        }
    }
    if let Some(e) = first_error {
        report.stopped(&e);
        return Err(e);
    }
    check_cancel(options)?;

    report.phase(Phase::Finishing);
    {
        let (s, d) = (staging.clone(), descriptor.clone());
        let unfinished = plan.unfinished;
        blocking(move || s.finish(&d, &unfinished)).await?;
    }
    report.phase(Phase::Done);
    Ok(())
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
    stop: Cancel,
) -> Result<JobDone, DownloadError> {
    let key = ObjectKey::chunk(job.chunk.blake3());
    let expect = Expect::Chunk(job.chunk.clone());
    let reused = match options.reuse.clone() {
        Some(reuse) => {
            let chunk = job.chunk.clone();
            blocking(move || Ok(reuse.chunk(&chunk))).await?
        }
        None => None,
    };
    let (decoded, fetched) = match reused {
        Some(bytes) => (bytes, 0),
        None => fetch_checked(&*source, &staging, &key, expect, &options, &stop).await?,
    };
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
    stop: &Cancel,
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
        // Only the fetch and the wait are cut short; file work always finishes.
        let result = tokio::select! {
            result = source.fetch(key, &mut buf, limit) => result,
            () = stop.cancelled() => {
                save_partial(staging, &name, &buf, limit).await?;
                return Err(DownloadError::Cancelled);
            }
        };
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
                // A dropped connection that still brought real progress (a
                // slow, flaky link) doesn't count against the retries.
                if buf.len() >= before + PROGRESS_FORGIVES {
                    continue;
                }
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
        tokio::select! {
            () = tokio::time::sleep(backoff(options, failures)) => {}
            () = stop.cancelled() => return Err(DownloadError::Cancelled),
        }
    }
}

/// Received bytes that make a failed attempt not count as a failure.
const PROGRESS_FORGIVES: usize = 256 * 1024;

fn check_cancel(options: &Options) -> Result<(), DownloadError> {
    if options.cancel.is_cancelled() {
        Err(DownloadError::Cancelled)
    } else {
        Ok(())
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
