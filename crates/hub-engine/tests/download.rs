//! Downloading a release into staging (#11) through the `Source` seam, here
//! with a local folder and fault-injecting wrappers around it. The Worker's
//! HTTP source has its own tests in `worker_source.rs`.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::publish::{Published, TestFile, descriptor_ref, file, noise, publish, text};
use common::temp::TempDir;
use common::*;
use hub_engine::download::{
    DownloadError, Event, FolderSource, ObjectKey, Options, Phase, Source, SourceError,
    StagedBuild, stage,
};
use serde_json::json;
use tokio::sync::mpsc;

const KIB: usize = 1024;

fn fast() -> Options {
    Options {
        backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(2),
        ..Options::default()
    }
}

/// What a fault hook may do to one fetch: pass, change the bytes, or fail.
type Hook = dyn Fn(&str, usize, &mut Vec<u8>) -> Option<SourceError> + Send + Sync;

/// A folder source that counts fetches per key and lets a test interfere.
struct Faulty {
    inner: FolderSource,
    hook: Box<Hook>,
    fetches: Mutex<HashMap<String, usize>>,
}

impl Faulty {
    fn new(root: &Path) -> Self {
        Self::with(root, |_, _, _| None)
    }

    fn with(
        root: &Path,
        hook: impl Fn(&str, usize, &mut Vec<u8>) -> Option<SourceError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: FolderSource::new(root),
            hook: Box::new(hook),
            fetches: Mutex::new(HashMap::new()),
        }
    }

    fn count(&self, key: &str) -> usize {
        self.fetches.lock().unwrap().get(key).copied().unwrap_or(0)
    }

    fn fetched(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.fetches.lock().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }
}

impl Source for Faulty {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        let attempt = {
            let mut fetches = self.fetches.lock().unwrap();
            let n = fetches.entry(key.as_str().to_owned()).or_insert(0);
            *n += 1;
            *n
        };
        self.inner.fetch(key, buf, limit).await?;
        match (self.hook)(key.as_str(), attempt, buf) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// A small build: an executable, an incompressible file spanning several
/// chunks, an empty file, and a file that repeats another's first chunk.
fn sample() -> Published {
    let data = noise("data", 700 * KIB);
    let mut exe = file("Windows/App.exe", text("MZ app ", 300 * KIB));
    exe.executable = true;
    publish(
        vec![
            exe,
            file("Windows/Content/data.pak", data.clone()),
            file("Windows/empty.txt", Vec::new()),
            file("Windows/Content/copy.pak", data[..256 * KIB].to_vec()),
        ],
        256 * KIB,
    )
}

struct Fixture {
    published: Published,
    source_dir: TempDir,
    staging: TempDir,
}

fn fixture(published: Published) -> Fixture {
    let source_dir = TempDir::new("source");
    published.write_to(source_dir.path());
    Fixture {
        published,
        source_dir,
        staging: TempDir::new("staging"),
    }
}

async fn run(
    f: &Fixture,
    source: Arc<Faulty>,
    options: &Options,
) -> Result<StagedBuild, DownloadError> {
    let release = accepted_release(descriptor_ref(&f.published));
    stage(source, &release, f.staging.path(), options, None).await
}

fn assert_staged(staged: &StagedBuild, files: &[TestFile]) {
    for f in files {
        let path = staged.build_root().join(&f.path);
        assert_eq!(std::fs::read(&path).unwrap(), f.bytes, "{}", f.path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o111 != 0, f.executable, "{} mode {mode:o}", f.path);
        }
    }
}

fn build_dir(f: &Fixture) -> std::path::PathBuf {
    f.staging
        .path()
        .join(f.published.descriptor_hex())
        .join("build")
}

// ---- Staging a build ----

#[tokio::test]
async fn stages_every_file_and_verifies_it() {
    let f = fixture(sample());
    let source = Arc::new(Faulty::new(f.source_dir.path()));
    let staged = run(&f, source.clone(), &fast()).await.unwrap();
    assert_staged(&staged, &f.published.files);
    assert_eq!(staged.build_root(), build_dir(&f));
    assert_eq!(staged.descriptor().files().len(), 4);
    assert_eq!(staged.descriptor_bytes(), &f.published.descriptor[..]);
    // The repeated chunk is fetched once; nothing is fetched twice.
    assert!(source.fetched().iter().all(|k| source.count(k) == 1));
    assert_eq!(source.fetched().len(), f.published.objects.len());
    // The sample really exercises both codecs.
    let d: serde_json::Value = serde_json::from_slice(&f.published.descriptor).unwrap();
    let codecs: Vec<&str> = d["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|f| f["chunks"].as_array().unwrap())
        .map(|c| c["codec"].as_str().unwrap())
        .collect();
    assert!(codecs.contains(&"zstd") && codecs.contains(&"raw"));
}

#[tokio::test]
async fn a_descriptor_that_doesnt_match_the_record_is_refused() {
    let f = fixture(sample());
    let tampered = String::from_utf8(f.published.descriptor.clone())
        .unwrap()
        .replace("full-hash", "iostore-runtime-verified");
    std::fs::write(
        f.source_dir.path().join(f.published.descriptor_key()),
        tampered,
    )
    .unwrap();
    let source = Arc::new(Faulty::new(f.source_dir.path()));
    let err = run(&f, source.clone(), &fast()).await.unwrap_err();
    assert!(
        matches!(&err, DownloadError::Corrupt { key } if key.as_str() == f.published.descriptor_key()),
        "{err:?}"
    );
    assert_eq!(source.fetched(), vec![f.published.descriptor_key()]);
}

// ---- Chunk checks ----

#[tokio::test]
async fn a_bad_chunk_is_refetched_and_never_used() {
    let f = fixture(sample());
    let victim = f.published.chunk_keys()[0].clone();
    let v = victim.clone();
    let source = Arc::new(Faulty::with(
        f.source_dir.path(),
        move |key, attempt, buf| {
            if key == v && attempt == 1 {
                buf[0] ^= 1;
            }
            None
        },
    ));
    let staged = run(&f, source.clone(), &fast()).await.unwrap();
    assert_staged(&staged, &f.published.files);
    assert_eq!(source.count(&victim), 2);
}

#[tokio::test]
async fn a_chunk_that_stays_bad_fails_and_nothing_uses_it() {
    let f = fixture(publish(
        vec![
            file("a.bin", noise("a", 10 * KIB)),
            file("b.bin", noise("b", 10 * KIB)),
        ],
        64 * KIB,
    ));
    let victim = format!(
        "chunks/{}",
        blake3::hash(&f.published.files[1].bytes).to_hex()
    );
    let v = victim.clone();
    let source = Arc::new(Faulty::with(f.source_dir.path(), move |key, _, buf| {
        if key == v {
            buf[0] ^= 1;
        }
        None
    }));
    let options = Options {
        retries: 3,
        ..fast()
    };
    let err = run(&f, source.clone(), &options).await.unwrap_err();
    assert!(
        matches!(&err, DownloadError::Corrupt { key } if key.as_str() == victim),
        "{err:?}"
    );
    assert_eq!(source.count(&victim), 4);
    assert!(!build_dir(&f).join("b.bin").exists());
}

/// One file of one chunk, stored as `stored` and declared as `decoded`.
fn one_chunk(stored: Vec<u8>, decoded: &[u8], codec: &str) -> Published {
    let digest = blake3::hash(decoded).to_hex().to_string();
    let descriptor = serde_json::to_vec(&json!({
        "schema": 1,
        "container_mode": "full-hash",
        "entry": { "executable": "a.bin" },
        "files": [{
            "path": "a.bin",
            "length": decoded.len(),
            "blake3": digest,
            "executable": true,
            "chunks": [{
                "blake3": digest,
                "length": decoded.len(),
                "codec": codec,
                "encoded_length": stored.len(),
            }],
        }],
    }))
    .unwrap();
    let mut objects = std::collections::BTreeMap::new();
    objects.insert(format!("chunks/{digest}"), stored);
    objects.insert(
        format!("descriptors/{}", blake3::hash(&descriptor).to_hex()),
        descriptor.clone(),
    );
    Published {
        descriptor,
        objects,
        files: vec![TestFile {
            executable: true,
            ..file("a.bin", decoded.to_vec())
        }],
    }
}

async fn stage_one(p: Published) -> Result<StagedBuild, DownloadError> {
    let f = fixture(p);
    let source = Arc::new(Faulty::new(f.source_dir.path()));
    let options = Options {
        retries: 1,
        ..fast()
    };
    run(&f, source, &options).await
}

#[tokio::test]
async fn decompression_stops_at_the_declared_length() {
    // 8 MiB of one byte, declared as its first 1 MiB. (Not zeros: a new
    // part file is all zeros, so a zero chunk is already in place.)
    let bomb = zstd::bulk::compress(&vec![7u8; 8 * KIB * KIB], 3).unwrap();
    let err = stage_one(one_chunk(bomb, &vec![7u8; KIB * KIB], "zstd"))
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

#[tokio::test]
async fn decompression_is_bounded_when_the_frame_gives_no_size() {
    // No content size in the header: only the output buffer's capacity
    // (the signed length) stops it.
    let bomb = framed(&vec![7u8; 8 * KIB * KIB], 22);
    let err = stage_one(one_chunk(bomb, &vec![7u8; KIB * KIB], "zstd"))
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
    let short = framed(&vec![7u8; 1000], 22);
    let err = stage_one(one_chunk(short, &vec![7u8; 1001], "zstd"))
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

#[tokio::test]
async fn a_chunk_that_decodes_short_is_refused() {
    let short = zstd::bulk::compress(&vec![7u8; 1000], 3).unwrap();
    let err = stage_one(one_chunk(short, &vec![7u8; 1001], "zstd"))
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

/// A zstd frame whose header asks for a 2^`window_log` byte window and
/// doesn't declare its content size.
fn framed(data: &[u8], window_log: u32) -> Vec<u8> {
    use std::io::Write;
    use zstd::zstd_safe::CParameter;
    let mut enc = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
    enc.include_contentsize(false).unwrap();
    enc.set_parameter(CParameter::WindowLog(window_log))
        .unwrap();
    // Given everything in one call, zstd shrinks the window to the input;
    // a first call that isn't the end keeps the window asked for.
    enc.write_all(&data[..1]).unwrap();
    enc.flush().unwrap();
    enc.write_all(&data[1..]).unwrap();
    let frame = enc.finish().unwrap();
    // Frame header: magic (4 bytes), descriptor, then the window byte, whose
    // top five bits are the exponent above 10 (RFC 8878, 3.1.1.1.2).
    assert_eq!(frame[4] & 0x20, 0, "not single-segment");
    assert_eq!(u32::from(frame[5] >> 3) + 10, window_log);
    frame
}

#[tokio::test]
async fn a_zstd_window_above_4_mib_is_refused() {
    let data = text("window ", 64 * KIB);
    // The same bytes with a 4 MiB window stage; with 128 MiB they don't.
    stage_one(one_chunk(framed(&data, 22), &data, "zstd"))
        .await
        .unwrap();
    let err = stage_one(one_chunk(framed(&data, 27), &data, "zstd"))
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

#[tokio::test]
async fn a_raw_chunk_is_checked_too() {
    let data = noise("raw", 4 * KIB);
    let mut wrong = data.clone();
    wrong[100] ^= 0x80;
    let err = stage_one(one_chunk(wrong, &data, "raw")).await.unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

// ---- Resuming ----

#[tokio::test]
async fn an_interrupted_download_resumes_without_refetching_verified_chunks() {
    let f = fixture(sample());
    let keys = f.published.chunk_keys();
    // Objects are fetched in order of first use, so with one connection the
    // last chunk of `data.pak` is the last fetched (`copy.pak` reuses its first).
    let last = format!(
        "chunks/{}",
        blake3::hash(&f.published.files[1].bytes[512 * KIB..]).to_hex()
    );
    let missing = last.clone();
    let first = Arc::new(Faulty::with(f.source_dir.path(), move |key, _, _| {
        (key == missing).then_some(SourceError::NotFound)
    }));
    let one_at_a_time = Options {
        concurrency: 1,
        ..fast()
    };
    let err = run(&f, first.clone(), &one_at_a_time).await.unwrap_err();
    assert!(
        matches!(&err, DownloadError::Source { key, error: SourceError::NotFound } if key.as_str() == last),
        "{err:?}"
    );
    assert_eq!(first.fetched().len(), keys.len() + 1);

    let second = Arc::new(Faulty::new(f.source_dir.path()));
    let staged = run(&f, second.clone(), &fast()).await.unwrap();
    assert_staged(&staged, &f.published.files);
    // Only what was missing is fetched again; the descriptor is reused too.
    assert_eq!(second.fetched(), vec![last]);
}

#[tokio::test]
async fn staging_is_checked_again_on_resume_never_trusted() {
    let f = fixture(sample());
    let staged = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    // Damage a finished file: its chunks are fetched again, nothing else.
    let exe = staged.build_root().join("Windows/App.exe");
    let mut bytes = std::fs::read(&exe).unwrap();
    bytes[10] ^= 1;
    std::fs::write(&exe, bytes).unwrap();
    // And plant files the descriptor doesn't list.
    std::fs::write(staged.build_root().join("extra.dll"), b"x").unwrap();
    std::fs::create_dir_all(staged.build_root().join(".hub/roots")).unwrap();
    std::fs::write(staged.build_root().join(".hub/roots/9.json"), b"x").unwrap();

    let again = Arc::new(Faulty::new(f.source_dir.path()));
    let staged = run(&f, again.clone(), &fast()).await.unwrap();
    assert_staged(&staged, &f.published.files);
    // Only the damaged chunk is fetched; the file's good chunk is reused.
    let damaged = format!(
        "chunks/{}",
        blake3::hash(&f.published.files[0].bytes[..256 * KIB]).to_hex()
    );
    assert_eq!(again.fetched(), vec![damaged]);
    assert!(!staged.build_root().join("extra.dll").exists());
    assert!(!staged.build_root().join(".hub").exists());
}

#[tokio::test]
async fn a_damaged_descriptor_in_staging_is_fetched_again() {
    let f = fixture(sample());
    run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    let saved = f
        .staging
        .path()
        .join(f.published.descriptor_hex())
        .join("descriptor.json");
    std::fs::write(&saved, b"{}").unwrap();
    let again = Arc::new(Faulty::new(f.source_dir.path()));
    run(&f, again.clone(), &fast()).await.unwrap();
    assert_eq!(again.fetched(), vec![f.published.descriptor_key()]);
}

// ---- Retries and pauses ----

#[tokio::test]
async fn transient_errors_are_retried_then_given_up() {
    let f = fixture(sample());
    let victim = f.published.chunk_keys()[1].clone();
    let v = victim.clone();
    let flaky = Arc::new(Faulty::with(f.source_dir.path(), move |key, attempt, _| {
        (key == v && attempt <= 2).then(|| SourceError::Unavailable("reset".into()))
    }));
    run(&f, flaky.clone(), &fast()).await.unwrap();
    assert_eq!(flaky.count(&victim), 3);

    let f = fixture(sample());
    let v = victim.clone();
    let down = Arc::new(Faulty::with(f.source_dir.path(), move |key, _, _| {
        (key == v).then(|| SourceError::Unavailable("reset".into()))
    }));
    let options = Options {
        retries: 2,
        ..fast()
    };
    let err = run(&f, down.clone(), &options).await.unwrap_err();
    assert!(
        matches!(&err, DownloadError::Unavailable { key, .. } if key.as_str() == victim),
        "{err:?}"
    );
    assert_eq!(down.count(&victim), 3);
}

#[tokio::test]
async fn the_daily_quota_pauses_the_download_without_retrying() {
    let f = fixture(sample());
    let victim = f.published.chunk_keys()[0].clone();
    let v = victim.clone();
    let source = Arc::new(Faulty::with(f.source_dir.path(), move |key, _, _| {
        (key == v).then_some(SourceError::DailyQuota {
            resume_at: 1_800_000_060,
        })
    }));
    let (tx, mut rx) = mpsc::channel(64);
    let release = accepted_release(descriptor_ref(&f.published));
    let err = stage(
        source.clone(),
        &release,
        f.staging.path(),
        &fast(),
        Some(tx),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            DownloadError::DailyQuota {
                resume_at: 1_800_000_060
            }
        ),
        "{err:?}"
    );
    assert_eq!(source.count(&victim), 1);
    let mut paused = false;
    while let Ok(event) = rx.try_recv() {
        paused |= matches!(
            event,
            Event::Paused {
                resume_at: 1_800_000_060
            }
        );
    }
    assert!(paused);
}

#[tokio::test]
async fn a_refusal_stops_the_download() {
    let f = fixture(sample());
    let source = Arc::new(Faulty::with(f.source_dir.path(), |_, _, _| {
        Some(SourceError::KeyRevoked)
    }));
    let err = run(&f, source.clone(), &fast()).await.unwrap_err();
    assert!(
        matches!(
            err,
            DownloadError::Source {
                error: SourceError::KeyRevoked,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(source.fetched().len(), 1);
}

// ---- Progress ----

async fn progress_events(interval: Duration) -> (Vec<Event>, u64) {
    let p = publish(vec![file("many.bin", noise("many", 160 * KIB))], 4 * KIB);
    let total = p.files[0].bytes.len() as u64;
    let f = fixture(p);
    let (tx, mut rx) = mpsc::channel(1024);
    let release = accepted_release(descriptor_ref(&f.published));
    let options = Options {
        progress_interval: interval,
        ..fast()
    };
    let source = Arc::new(Faulty::new(f.source_dir.path()));
    stage(source, &release, f.staging.path(), &options, Some(tx))
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (events, total)
}

fn progress(events: &[Event]) -> Vec<hub_engine::download::Progress> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Progress(p) => Some(*p),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn progress_is_sent_in_coalesced_batches() {
    // 40 chunks, but a long interval: only phase changes and the end.
    let (events, total) = progress_events(Duration::from_secs(3600)).await;
    let p = progress(&events);
    assert!(p.len() <= 4, "{p:?}");
    let last = p.last().unwrap();
    assert_eq!(last.phase, Phase::Done);
    assert_eq!((last.done_bytes, last.total_bytes), (total, total));
}

#[tokio::test]
async fn progress_only_goes_up() {
    let (events, total) = progress_events(Duration::ZERO).await;
    let p = progress(&events);
    assert!(p.len() >= 40, "{}", p.len());
    assert!(p.windows(2).all(|w| w[0].done_bytes <= w[1].done_bytes));
    assert!(p.iter().all(|e| e.total_bytes == total));
    assert!(p.iter().any(|e| e.phase == Phase::Downloading));
    assert!(p.last().unwrap().downloaded_bytes > 0);
}

// ---- Staging folder safety ----

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_in_staging_is_refused() {
    let f = fixture(sample());
    let elsewhere = TempDir::new("elsewhere");
    let dir = f.staging.path().join(f.published.descriptor_hex());
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), dir.join("build")).unwrap();
    let err = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap_err();
    assert!(
        matches!(err, DownloadError::UnsafeStaging { .. }),
        "{err:?}"
    );
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_file_in_staging_is_replaced_not_followed() {
    let f = fixture(sample());
    run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    let outside = TempDir::new("outside");
    let target = outside.path().join("victim.txt");
    std::fs::write(&target, b"keep me").unwrap();
    let link = build_dir(&f).join("Windows/App.exe");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let staged = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    assert_staged(&staged, &f.published.files);
    assert_eq!(std::fs::read(&target).unwrap(), b"keep me");
    assert!(
        !std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[tokio::test]
async fn a_hard_linked_leftover_is_never_written_through() {
    let f = fixture(sample());
    // Something outside staging (an installed build's file, say) that a
    // leftover part file and a finished file are hard links to.
    let outside = TempDir::new("linked");
    let victim = outside.path().join("installed.exe");
    let original = noise("installed", 300 * KIB);
    std::fs::write(&victim, &original).unwrap();
    let dir = f.staging.path().join(f.published.descriptor_hex());
    std::fs::create_dir_all(dir.join("parts")).unwrap();
    std::fs::create_dir_all(dir.join("build/Windows/Content")).unwrap();
    std::fs::hard_link(&victim, dir.join("parts/0")).unwrap();
    std::fs::hard_link(&victim, dir.join("build/Windows/Content/data.pak")).unwrap();

    let staged = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    assert_staged(&staged, &f.published.files);
    assert_eq!(std::fs::read(&victim).unwrap(), original);
}

#[cfg(unix)]
#[tokio::test]
async fn a_finished_file_with_the_wrong_mode_is_rebuilt_from_what_is_there() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture(sample());
    let staged = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    let exe = staged.build_root().join("Windows/App.exe");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o644)).unwrap();
    let again = Arc::new(Faulty::new(f.source_dir.path()));
    let staged = run(&f, again.clone(), &fast()).await.unwrap();
    assert_staged(&staged, &f.published.files);
    assert!(again.fetched().is_empty(), "{:?}", again.fetched());
}

/// A folder source whose every fetch first waits.
struct Slow(FolderSource, Duration);

impl Source for Slow {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        tokio::time::sleep(self.1).await;
        self.0.fetch(key, buf, limit).await
    }
}

#[tokio::test]
async fn a_cancelled_download_stops_and_resumes_later() {
    let f = fixture(sample());
    let release = accepted_release(descriptor_ref(&f.published));
    let options = fast();
    let cancel = options.cancel.clone();
    let slow = Arc::new(Slow(
        FolderSource::new(f.source_dir.path()),
        Duration::from_secs(30),
    ));
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let err = stage(slow, &release, f.staging.path(), &options, None)
        .await
        .unwrap_err();
    canceller.await.unwrap();
    assert_eq!(err, DownloadError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));

    let staged = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap();
    assert_staged(&staged, &f.published.files);
}

#[cfg(windows)]
#[tokio::test]
async fn a_junction_in_staging_is_refused() {
    let f = fixture(sample());
    let elsewhere = TempDir::new("junction-target");
    let dir = f.staging.path().join(f.published.descriptor_hex());
    std::fs::create_dir_all(&dir).unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(dir.join("build"))
        .arg(elsewhere.path())
        .status()
        .unwrap();
    assert!(status.success());
    let err = run(&f, Arc::new(Faulty::new(f.source_dir.path())), &fast())
        .await
        .unwrap_err();
    assert!(
        matches!(err, DownloadError::UnsafeStaging { .. }),
        "{err:?}"
    );
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
