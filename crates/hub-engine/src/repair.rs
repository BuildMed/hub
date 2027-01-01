//! Repairing an installed product's active build (#21; ADR 0002, ADR 0004).
//!
//! [`repair`] (or [`verify_active_build`] followed by [`repair_verified`] when
//! the caller must keep the trust store off an async task) verifies every file
//! of the product's active build against its signed descriptor — including full
//! BLAKE3 hashing of `size-only` files (ADR 0004, "Before every launch") — and
//! refetches only the chunks that don't match.
//!
//! - **Hard-link safety (ADR 0004):** repair never opens an existing build file
//!   for writing. Each damaged or missing file is assembled fresh in staging
//!   (copying any still-valid chunks out of the damaged file read-only), placed
//!   at a fresh temporary name in the build folder, verified where it lands,
//!   and atomically swapped over the old name. Any other hard link to the old
//!   file keeps its old bytes untouched.
//! - **Extra files and links:** entries inside `builds\<buildId>\` that the
//!   signed descriptor doesn't list (besides `.hub\`), including symlinks and
//!   junctions, are removed without ever being followed.
//! - **Damaged evidence or receipt:** if `receipt.json` is missing, unreadable
//!   or moved, if `.hub\` is missing or damaged, or if the build's epoch was
//!   revoked, [`verify_active_build`] returns [`RepairError::NeedsReinstall`]
//!   (still learning any readable root chain first) so the caller can reinstall
//!   the channel's current release under the normal accepting rules.
//! - **Running builds:** refuses to repair a build that is currently running
//!   ([`RepairError::BuildInUse`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::sync::mpsc;

use crate::descriptor::{BuildDescriptor, FileEntry, HUB_FOLDER};
use crate::digest::Blake3Digest;
use crate::download::{
    self, DownloadError, Event, Options, Phase, Progress, Source, Track, VerifiedDescriptor,
};
use crate::id::{BuildId, ProductId};
use crate::install::fs::{EntryKind, Fs, FsError};
use crate::install::{InstallError, Machine, ProductLock, build_in_use, fits};
use crate::launch::{LaunchError, read_evidence, this_platform};
use crate::record::{Arch, Os};
use crate::trust::{Trust, TrustError, TrustStore};

const BUILDS: &str = "builds";
const STAGING: &str = "staging";
const STAGED_FILES: &str = "build";
const READ_BUFFER: usize = 1024 * 1024;

/// Why repairing a product failed.
#[derive(Debug, Error)]
pub enum RepairError {
    #[error("the product isn't installed in this Library")]
    NotInstalled,
    #[error("build {build} is running, so it can't be repaired")]
    BuildInUse { build: BuildId },
    /// The receipt or `.hub\` evidence is damaged, missing, moved or revoked,
    /// so the active build can't be repaired from its own descriptor; reinstall
    /// the channel's current release instead.
    #[error("the installed build can't be verified ({0}); reinstall the product")]
    NeedsReinstall(String),
    #[error("this build is for {os:?} on {arch:?}, so it can't be repaired here")]
    WrongPlatform { os: Os, arch: Arch },
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error(transparent)]
    Trust(#[from] TrustError),
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("{path}: {reason}")]
    StagedCorrupt { path: String, reason: &'static str },
    #[error("{path:?}: {message}")]
    Io { path: PathBuf, message: String },
}

/// An active build whose receipt and `.hub\` signed evidence passed
/// [`Trust::authorise_launch`], ready for [`repair_verified`].
#[derive(Debug, Clone)]
pub struct VerifiedBuild {
    product: ProductId,
    build: BuildId,
    descriptor: BuildDescriptor,
    descriptor_bytes: Vec<u8>,
    descriptor_digest: Blake3Digest,
    track: Track,
}

impl VerifiedBuild {
    /// The track its signed record names: where its files are downloaded from.
    pub fn track(&self) -> &Track {
        &self.track
    }

    pub fn product(&self) -> &ProductId {
        &self.product
    }

    pub fn build(&self) -> &BuildId {
        &self.build
    }

    pub fn descriptor(&self) -> &BuildDescriptor {
        &self.descriptor
    }

    pub fn descriptor_digest(&self) -> Blake3Digest {
        self.descriptor_digest
    }
}

/// What [`repair`] / [`repair_verified`] verified and fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    pub build: BuildId,
    pub descriptor: Blake3Digest,
    /// Total files listed by the build's signed descriptor.
    pub verified_files: usize,
    /// Files restored or replaced because they were missing, corrupted, had
    /// the wrong mode or were replaced by a link/folder.
    pub repaired_files: usize,
    /// Extra entries (files, folders or links outside `.hub\`) removed from
    /// the build tree.
    pub removed_extras: usize,
    /// Encoded bytes downloaded from the source to replace bad/missing chunks.
    pub downloaded_bytes: u64,
    /// Non-fatal cleanup issues after the repair completed (e.g. removing
    /// staging).
    pub warnings: Vec<String>,
}

/// Checks the product's active build receipt and `.hub\` signed evidence
/// offline, learning any readable roots first. Call under the product's lock
/// before [`repair_verified`].
pub fn verify_active_build<F: Fs, T: TrustStore>(
    machine: &Machine<F>,
    trust: &Trust<T>,
    lock: &ProductLock,
    library: &Path,
    running: &[BuildId],
) -> Result<VerifiedBuild, RepairError> {
    let product = lock.product();
    let fs = machine.fs();
    let lib = fs.open_path(library).map_err(install_at(library))?;
    let product_path = library.join(product.as_str());
    let product_dir = match fs.open_dir(&lib, product.as_str()) {
        Ok(dir) => dir,
        Err(FsError::NotFound) => return Err(RepairError::NotInstalled),
        Err(e) => return Err(install_at(&product_path)(e)),
    };
    let receipt = match machine.receipt(library, product) {
        Ok(Some(r)) => r,
        Ok(None) => return Err(RepairError::NeedsReinstall("there is no receipt".into())),
        Err(InstallError::BadReceipt { message, .. }) => {
            return Err(RepairError::NeedsReinstall(format!(
                "the receipt is unreadable: {message}"
            )));
        }
        Err(e) => return Err(RepairError::Install(e)),
    };
    let build = receipt.build().clone();
    if running.contains(&build) {
        return Err(RepairError::BuildInUse { build });
    }
    let here = fs
        .path_of(&product_dir)
        .map_err(install_at(&product_path))?;
    let volume = fs
        .volume_id(&product_dir)
        .map_err(install_at(&product_path))?;
    if here.to_str() != Some(receipt.path()) || volume != receipt.volume() {
        return Err(RepairError::NeedsReinstall(
            "the product was copied or moved here".into(),
        ));
    }

    let builds_path = product_path.join(BUILDS);
    let builds = match fs.open_dir(&product_dir, BUILDS) {
        Ok(dir) => dir,
        Err(FsError::NotFound | FsError::Unsafe) => {
            return Err(RepairError::NeedsReinstall(
                "the builds folder is missing or unsafe".into(),
            ));
        }
        Err(e) => return Err(install_at(&builds_path)(e)),
    };
    let build_path = builds_path.join(build.as_str());
    let build_dir = match fs.open_dir(&builds, build.as_str()) {
        Ok(dir) => dir,
        Err(FsError::NotFound | FsError::Unsafe) => {
            return Err(RepairError::NeedsReinstall(
                "the active build folder is missing or unsafe".into(),
            ));
        }
        Err(FsError::InUse) => return Err(RepairError::BuildInUse { build }),
        Err(e) => return Err(install_at(&build_path)(e)),
    };
    // Cross-user / post-restart in-use probe (#69): `build_dir` is our only
    // open handle to the build folder here.
    match build_in_use(fs, &build_dir) {
        Ok(true) | Err(FsError::InUse) => return Err(RepairError::BuildInUse { build }),
        Ok(false) => {}
        Err(e) => return Err(install_at(&build_path)(e)),
    }

    let (evidence, descriptor_bytes) =
        read_evidence(fs, trust, &build_dir, &build_path).map_err(map_evidence_error)?;
    let authorised = trust
        .authorise_launch(&evidence, &descriptor_bytes)
        .map_err(|e| {
            if LaunchError::Trust(e.clone()).needs_repair() {
                RepairError::NeedsReinstall(e.to_string())
            } else {
                RepairError::Trust(e)
            }
        })?;
    let record = authorised.record();
    if record.product() != product {
        return Err(RepairError::NeedsReinstall(
            "the signed record is for another product".into(),
        ));
    }
    if record.build_id() != &build {
        return Err(RepairError::NeedsReinstall(
            "the signed record is for another build".into(),
        ));
    }
    if record.descriptor().blake3() != receipt.descriptor() {
        return Err(RepairError::NeedsReinstall(
            "the signed record is for another descriptor".into(),
        ));
    }
    if Some((record.os(), record.arch())) != this_platform() {
        return Err(RepairError::WrongPlatform {
            os: record.os(),
            arch: record.arch(),
        });
    }

    Ok(VerifiedBuild {
        product: product.clone(),
        build,
        descriptor: authorised.descriptor().clone(),
        descriptor_bytes,
        descriptor_digest: receipt.descriptor(),
        track: Track::of(record),
    })
}

/// Verifies every file of `product`'s active build against its signed
/// descriptor and refetches only the chunks that don't match, swapping fresh
/// files into place without modifying hard-linked files in place.
#[allow(clippy::too_many_arguments)]
pub async fn repair<F: Fs, S: Source + 'static, T: TrustStore>(
    machine: &Machine<F>,
    trust: &Trust<T>,
    source: Arc<S>,
    lock: &ProductLock,
    library: &Path,
    running: &[BuildId],
    options: &Options,
    events: Option<mpsc::Sender<Event>>,
) -> Result<Repaired, RepairError> {
    let verified = verify_active_build(machine, trust, lock, library, running)?;
    repair_verified(
        machine, source, lock, library, &verified, running, options, events,
    )
    .await
}

/// Repairs a build already authenticated by [`verify_active_build`]. Does not
/// borrow [`Trust`] across `.await`, so callers on multi-threaded runtimes can
/// spawn it directly.
#[allow(clippy::too_many_arguments)]
pub async fn repair_verified<F: Fs, S: Source + 'static>(
    machine: &Machine<F>,
    source: Arc<S>,
    lock: &ProductLock,
    library: &Path,
    verified: &VerifiedBuild,
    running: &[BuildId],
    options: &Options,
    events: Option<mpsc::Sender<Event>>,
) -> Result<Repaired, RepairError> {
    if lock.product() != &verified.product {
        return Err(RepairError::Install(InstallError::WrongLock));
    }
    if running.contains(&verified.build) {
        return Err(RepairError::BuildInUse {
            build: verified.build.clone(),
        });
    }
    if options.cancel.is_cancelled() {
        return Err(RepairError::Download(DownloadError::Cancelled));
    }

    let scan = scan_build(machine.fs(), library, verified, options, events.as_ref())?;
    let total_files = verified.descriptor.files().len();
    let total_bytes = verified.descriptor.total_length();

    if scan.damaged.is_empty() && scan.extras.is_empty() && scan.bad_dirs.is_empty() {
        send_progress(
            events.as_ref(),
            Progress {
                phase: Phase::Done,
                done_bytes: total_bytes,
                total_bytes,
                downloaded_bytes: 0,
            },
        );
        return Ok(Repaired {
            build: verified.build.clone(),
            descriptor: verified.descriptor_digest,
            verified_files: total_files,
            repaired_files: 0,
            removed_extras: 0,
            downloaded_bytes: 0,
            warnings: Vec::new(),
        });
    }

    let mut downloaded_bytes = 0u64;
    if !scan.damaged.is_empty() {
        let staging_root = machine.prepare_staging(lock, library)?;
        let staged = download::stage_subset(
            source,
            VerifiedDescriptor {
                descriptor: Arc::new(verified.descriptor.clone()),
                bytes: verified.descriptor_bytes.clone(),
                digest: verified.descriptor_digest,
            },
            &staging_root,
            scan.damaged.clone(),
            scan.existing_damaged,
            scan.undamaged_bytes,
            options,
            events.clone(),
        )
        .await?;
        downloaded_bytes = staged.downloaded_bytes;
    }

    if options.cancel.is_cancelled() {
        return Err(RepairError::Download(DownloadError::Cancelled));
    }
    if running.contains(&verified.build) {
        return Err(RepairError::BuildInUse {
            build: verified.build.clone(),
        });
    }

    let (repaired_files, removed_extras) = apply_repair(
        machine,
        library,
        verified,
        &scan.damaged,
        &scan.bad_dirs,
        &scan.extras,
    )?;

    let mut warnings = Vec::new();
    if !scan.damaged.is_empty()
        && let Err(e) = machine.discard_staging(lock, library, verified.descriptor_digest)
    {
        warnings.push(format!("removing staging: {e}"));
    }

    if scan.damaged.is_empty() {
        send_progress(
            events.as_ref(),
            Progress {
                phase: Phase::Done,
                done_bytes: total_bytes,
                total_bytes,
                downloaded_bytes: 0,
            },
        );
    }

    Ok(Repaired {
        build: verified.build.clone(),
        descriptor: verified.descriptor_digest,
        verified_files: total_files,
        repaired_files,
        removed_extras,
        downloaded_bytes,
        warnings,
    })
}

/// Everything the verification scan found in `builds\<buildId>\`.
struct ScanResult {
    /// Descriptor indices of files that must be restored (missing, corrupted,
    /// wrong mode, or replaced by a link/dir).
    damaged: Vec<usize>,
    /// Read-only handles to existing plain damaged files so `stage_subset` can
    /// salvage their intact chunks without ever writing to them.
    existing_damaged: HashMap<usize, File>,
    /// Bytes of files that already matched the descriptor completely.
    undamaged_bytes: u64,
    /// Expected subfolder locations currently occupied by a non-directory
    /// (file or link/reparse point) that must be removed before creating the
    /// folder.
    bad_dirs: Vec<(Vec<String>, String)>,
    /// Unexpected entries (files, dirs, links outside `.hub\`) to remove.
    extras: Vec<(Vec<String>, String)>,
}

/// Expected layout of one folder in the descriptor.
#[derive(Default)]
struct ExpectedDir {
    subdirs: BTreeMap<String, Vec<usize>>,
    files: BTreeMap<String, usize>,
}

fn build_expected_tree(descriptor: &BuildDescriptor) -> BTreeMap<String, ExpectedDir> {
    let mut tree: BTreeMap<String, ExpectedDir> = BTreeMap::new();
    tree.entry(String::new()).or_default();
    for (idx, file) in descriptor.files().iter().enumerate() {
        let segments: Vec<&str> = file.path().segments().collect();
        let mut parent = String::new();
        for (i, segment) in segments.iter().enumerate() {
            let last = i + 1 == segments.len();
            let dir = tree.entry(parent.clone()).or_default();
            if last {
                dir.files.insert((*segment).to_owned(), idx);
            } else {
                dir.subdirs
                    .entry((*segment).to_owned())
                    .or_default()
                    .push(idx);
            }
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(segment);
        }
    }
    tree
}

fn scan_build<F: Fs>(
    fs: &F,
    library: &Path,
    verified: &VerifiedBuild,
    options: &Options,
    events: Option<&mpsc::Sender<Event>>,
) -> Result<ScanResult, RepairError> {
    let product_path = library.join(verified.product.as_str());
    let builds_path = product_path.join(BUILDS);
    let build_path = builds_path.join(verified.build.as_str());
    let lib = fs.open_path(library).map_err(install_at(library))?;
    let product_dir = fs
        .open_dir(&lib, verified.product.as_str())
        .map_err(install_at(&product_path))?;
    let builds = fs
        .open_dir(&product_dir, BUILDS)
        .map_err(install_at(&builds_path))?;
    let build_dir = fs
        .open_dir(&builds, verified.build.as_str())
        .map_err(|e| match e {
            FsError::InUse => RepairError::BuildInUse {
                build: verified.build.clone(),
            },
            other => install_at(&build_path)(other),
        })?;
    // Probe again right before modifying `builds\<buildId>\` so a process
    // started while chunks were downloading isn't disturbed (#69).
    match build_in_use(fs, &build_dir) {
        Ok(true) | Err(FsError::InUse) => {
            return Err(RepairError::BuildInUse {
                build: verified.build.clone(),
            });
        }
        Ok(false) => {}
        Err(e) => return Err(install_at(&build_path)(e)),
    }

    let tree = build_expected_tree(&verified.descriptor);
    let total_bytes = verified.descriptor.total_length();
    let mut state = ScanState {
        descriptor: &verified.descriptor,
        tree: &tree,
        options,
        events,
        total_bytes,
        checked_bytes: 0,
        undamaged_bytes: 0,
        last_emit: None,
        damaged: HashSet::new(),
        existing_damaged: HashMap::new(),
        bad_dirs: Vec::new(),
        extras: Vec::new(),
        buf: vec![0u8; READ_BUFFER],
    };
    state.emit_checking(true);
    walk_scan(fs, &build_dir, &build_path, "", &[], &mut state)?;

    let mut damaged: Vec<usize> = state.damaged.into_iter().collect();
    damaged.sort_unstable();
    Ok(ScanResult {
        damaged,
        existing_damaged: state.existing_damaged,
        undamaged_bytes: state.undamaged_bytes,
        bad_dirs: state.bad_dirs,
        extras: state.extras,
    })
}

struct ScanState<'a> {
    descriptor: &'a BuildDescriptor,
    tree: &'a BTreeMap<String, ExpectedDir>,
    options: &'a Options,
    events: Option<&'a mpsc::Sender<Event>>,
    total_bytes: u64,
    checked_bytes: u64,
    undamaged_bytes: u64,
    last_emit: Option<Instant>,
    damaged: HashSet<usize>,
    existing_damaged: HashMap<usize, File>,
    bad_dirs: Vec<(Vec<String>, String)>,
    extras: Vec<(Vec<String>, String)>,
    buf: Vec<u8>,
}

impl ScanState<'_> {
    fn emit_checking(&mut self, force: bool) {
        if force
            || self
                .last_emit
                .is_none_or(|t| t.elapsed() >= self.options.progress_interval)
        {
            self.last_emit = Some(Instant::now());
            send_progress(
                self.events,
                Progress {
                    phase: Phase::Checking,
                    done_bytes: self.checked_bytes.min(self.total_bytes),
                    total_bytes: self.total_bytes,
                    downloaded_bytes: 0,
                },
            );
        }
    }
}

fn walk_scan<F: Fs>(
    fs: &F,
    dir: &F::Dir,
    dir_path: &Path,
    rel: &str,
    parents: &[String],
    state: &mut ScanState<'_>,
) -> Result<(), RepairError> {
    if state.options.cancel.is_cancelled() {
        return Err(RepairError::Download(DownloadError::Cancelled));
    }
    let expected = &state.tree[rel];
    let mut entries = fs.list_strict(dir).map_err(install_at(dir_path))?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    let mut seen_dirs = HashSet::new();
    let mut seen_files = HashSet::new();

    for entry in entries {
        if state.options.cancel.is_cancelled() {
            return Err(RepairError::Download(DownloadError::Cancelled));
        }
        if rel.is_empty() && entry.name == HUB_FOLDER {
            continue;
        }
        if let Some(sub_files) = expected.subdirs.get(&entry.name) {
            seen_dirs.insert(entry.name.clone());
            if entry.kind != EntryKind::Dir {
                state.bad_dirs.push((parents.to_vec(), entry.name.clone()));
                state.damaged.extend(sub_files.iter().copied());
                continue;
            }
            let child_path = dir_path.join(&entry.name);
            let child = match fs.open_dir(dir, &entry.name) {
                Ok(c) => c,
                Err(FsError::Unsafe) => {
                    state.bad_dirs.push((parents.to_vec(), entry.name.clone()));
                    state.damaged.extend(sub_files.iter().copied());
                    continue;
                }
                Err(e) => return Err(install_at(&child_path)(e)),
            };
            let child_rel = if rel.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel}/{}", entry.name)
            };
            let mut child_parents = parents.to_vec();
            child_parents.push(entry.name);
            walk_scan(fs, &child, &child_path, &child_rel, &child_parents, state)?;
        } else if let Some(&idx) = expected.files.get(&entry.name) {
            seen_files.insert(entry.name.clone());
            let file_entry = &state.descriptor.files()[idx];
            if entry.kind != EntryKind::File {
                state.damaged.insert(idx);
                continue;
            }
            let file_path = dir_path.join(&entry.name);
            let (mut file, meta) = match fs.open_read(dir, &entry.name) {
                Ok(pair) => pair,
                Err(FsError::NotFound | FsError::Unsafe) => {
                    state.damaged.insert(idx);
                    continue;
                }
                Err(e) => return Err(install_at(&file_path)(e)),
            };
            // ADR 0004: repair fully hashes EVERY file, including `size-only`
            // files. Check length, Unix mode and full BLAKE3.
            let ok = verify_full(&mut file, &meta, file_entry, &file_path, state)?;
            if ok {
                state.undamaged_bytes = state.undamaged_bytes.saturating_add(file_entry.length());
            } else {
                state.damaged.insert(idx);
                // Rewind so `stage_subset` can salvage any intact chunks
                // read-only without ever writing to the installed file.
                if file.seek(SeekFrom::Start(0)).is_ok() {
                    state.existing_damaged.insert(idx, file);
                }
            }
        } else {
            state.extras.push((parents.to_vec(), entry.name));
        }
    }

    for (name, sub_files) in &expected.subdirs {
        if !seen_dirs.contains(name) {
            state.damaged.extend(sub_files.iter().copied());
        }
    }
    for (name, &idx) in &expected.files {
        if !seen_files.contains(name) {
            state.damaged.insert(idx);
        }
    }
    Ok(())
}

/// Checks a file's length, Unix mode and full BLAKE3 hash (even if marked
/// `size-only`), updating checking progress as bytes are read.
fn verify_full(
    file: &mut File,
    meta: &crate::install::fs::FileMeta,
    entry: &FileEntry,
    path: &Path,
    state: &mut ScanState<'_>,
) -> Result<bool, RepairError> {
    if !fits(meta, entry) {
        return Ok(false);
    }
    let mut hasher = blake3::Hasher::new();
    let mut read = 0u64;
    let limit = entry.length().saturating_add(1);
    while read < limit {
        if state.options.cancel.is_cancelled() {
            return Err(RepairError::Download(DownloadError::Cancelled));
        }
        let room = (limit - read).min(state.buf.len() as u64) as usize;
        let n = match file.read(&mut state.buf[..room]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(RepairError::Io {
                    path: path.to_owned(),
                    message: e.to_string(),
                });
            }
        };
        hasher.update(&state.buf[..n]);
        read += n as u64;
        state.checked_bytes = state.checked_bytes.saturating_add(n as u64);
        state.emit_checking(false);
    }
    Ok(read == entry.length()
        && Blake3Digest::from(*hasher.finalize().as_bytes()) == entry.blake3())
}

/// Swaps all freshly staged repaired files into `builds\<buildId>\` and removes
/// unexpected entries, never modifying any existing file in place.
fn apply_repair<F: Fs>(
    machine: &Machine<F>,
    library: &Path,
    verified: &VerifiedBuild,
    damaged: &[usize],
    bad_dirs: &[(Vec<String>, String)],
    extras: &[(Vec<String>, String)],
) -> Result<(usize, usize), RepairError> {
    let fs = machine.fs();
    let product_path = library.join(verified.product.as_str());
    let builds_path = product_path.join(BUILDS);
    let build_path = builds_path.join(verified.build.as_str());

    let lib = fs.open_path(library).map_err(install_at(library))?;
    let product_dir = fs
        .open_dir(&lib, verified.product.as_str())
        .map_err(install_at(&product_path))?;
    let builds = fs
        .open_dir(&product_dir, BUILDS)
        .map_err(install_at(&builds_path))?;
    let build_dir = fs
        .open_dir(&builds, verified.build.as_str())
        .map_err(|e| match e {
            FsError::InUse => RepairError::BuildInUse {
                build: verified.build.clone(),
            },
            other => install_at(&build_path)(other),
        })?;
    // Probe again right before modifying `builds\<buildId>\` so a process
    // started while chunks were downloading isn't disturbed (#69).
    match build_in_use(fs, &build_dir) {
        Ok(true) | Err(FsError::InUse) => {
            return Err(RepairError::BuildInUse {
                build: verified.build.clone(),
            });
        }
        Ok(false) => {}
        Err(e) => return Err(install_at(&build_path)(e)),
    }

    // Remove wrong-kind entries occupying expected subfolders (never following
    // links) before creating missing subfolders.
    for (parents, name) in bad_dirs {
        if let Some(parent_dir) = open_rel_dir(fs, &build_dir, parents) {
            let entry_path = join_rel(&build_path, parents).join(name);
            match fs.remove(parent_dir.get(), name) {
                Ok(()) | Err(FsError::NotFound) => {}
                Err(e) => return Err(install_at(&entry_path)(e)),
            }
        }
    }

    let mut repaired_files = 0usize;
    if !damaged.is_empty() {
        let staging_path = product_path
            .join(STAGING)
            .join(verified.descriptor_digest.to_string())
            .join(STAGED_FILES);
        let staging_root = fs
            .open_dir(&product_dir, STAGING)
            .and_then(|d| fs.open_dir(&d, &verified.descriptor_digest.to_string()))
            .and_then(|d| fs.open_dir(&d, STAGED_FILES))
            .map_err(install_at(&staging_path))?;

        let mut synced_dirs: HashSet<String> = HashSet::new();
        for &idx in damaged {
            let entry = &verified.descriptor.files()[idx];
            let segments: Vec<&str> = entry.path().segments().collect();
            let (name, parents) = segments.split_last().expect("a path has a segment");
            let target_dir_path = parents.iter().fold(build_path.clone(), |p, s| p.join(s));
            let target_dir = ensure_rel_dir(fs, &build_dir, &build_path, parents)?;
            let stage_dir_path = parents.iter().fold(staging_path.clone(), |p, s| p.join(s));
            let stage_dir = open_rel_str_dir(fs, &staging_root, &staging_path, parents)?;

            swap_repaired_file(
                machine,
                stage_dir.get(),
                &stage_dir_path,
                target_dir.get(),
                &target_dir_path,
                name,
                entry,
            )?;
            repaired_files += 1;

            let key = parents.join("/");
            if synced_dirs.insert(key) {
                fs.sync_dir(target_dir.get())
                    .map_err(install_at(&target_dir_path))?;
            }
        }
        if synced_dirs.insert(String::new()) {
            fs.sync_dir(&build_dir).map_err(install_at(&build_path))?;
        }
    }

    let mut removed_extras = 0usize;
    for (parents, name) in extras {
        let parent_path = join_rel(&build_path, parents);
        let entry_path = parent_path.join(name);
        let Some(parent_dir) = open_rel_dir(fs, &build_dir, parents) else {
            continue;
        };
        match fs.remove(parent_dir.get(), name) {
            Ok(()) => removed_extras += 1,
            Err(FsError::NotFound) => {}
            Err(e) => return Err(install_at(&entry_path)(e)),
        }
    }

    Ok((repaired_files, removed_extras))
}

/// Writes a guaranteed fresh copy of `entry` into a pinned temporary file
/// (`Fs::create_new`), verifies its length and BLAKE3 while the handle stays
/// open and unshareable for write/delete, flushes it, and atomically commits
/// it over `name` by handle (`Fs::commit_file`).
///
/// Neither the existing `name` nor the temporary file is ever opened for
/// writing by another party or re-resolved by name between verification and
/// replacement (ADR 0004, "Safe path handling"), and any other hard link to
/// the old file keeps its old contents untouched.
fn swap_repaired_file<F: Fs>(
    machine: &Machine<F>,
    stage_dir: &F::Dir,
    stage_dir_path: &Path,
    target_dir: &F::Dir,
    target_dir_path: &Path,
    name: &str,
    entry: &FileEntry,
) -> Result<(), RepairError> {
    let fs = machine.fs();
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp = format!(
        "{name}~repair-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temp_path = target_dir_path.join(&temp);
    let final_path = target_dir_path.join(name);
    let stage_file_path = stage_dir_path.join(name);

    let (staged_file, staged_meta) = fs
        .open_read(stage_dir, name)
        .map_err(install_at(&stage_file_path))?;
    if !fits(&staged_meta, entry) {
        return Err(RepairError::StagedCorrupt {
            path: entry.path().to_string(),
            reason: "staged file doesn't match descriptor length or mode",
        });
    }

    machine.check_space(target_dir, target_dir_path, entry.length())?;
    let mut out = fs
        .create_new(target_dir, &temp, entry.executable())
        .map_err(install_at(&temp_path))?;

    let mut hasher = blake3::Hasher::new();
    let mut reader = staged_file.take(entry.length().saturating_add(1));
    let mut buf = vec![0u8; READ_BUFFER];
    let mut copied = 0u64;
    let write_res = (|| -> std::io::Result<()> {
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
            copied += n as u64;
        }
        out.sync_all()
    })();
    if let Err(e) = write_res {
        let _ = fs.remove_open_file(out, target_dir, &temp);
        return Err(RepairError::Io {
            path: temp_path,
            message: e.to_string(),
        });
    }
    if copied != entry.length()
        || Blake3Digest::from(*hasher.finalize().as_bytes()) != entry.blake3()
    {
        let _ = fs.remove_open_file(out, target_dir, &temp);
        return Err(RepairError::StagedCorrupt {
            path: entry.path().to_string(),
            reason: "staged file failed BLAKE3 verification while copying",
        });
    }

    // If a non-file (directory, symlink, junction) occupies `name`, remove it
    // without following it before committing the open handle into place.
    if matches!(fs.open_read(target_dir, name), Err(FsError::Unsafe))
        && let Err(e) = fs.remove(target_dir, name)
        && !matches!(e, FsError::NotFound)
    {
        let _ = fs.remove_open_file(out, target_dir, &temp);
        return Err(install_at(&final_path)(e));
    }

    // Commit by handle: on Windows the open handle is renamed directly over
    // `name`; on Unix the open file's identity is checked before renaming.
    // If a read-only target on Windows refuses replace-in-rename, unlink only
    // that directory entry (leaving any other hard link intact) and retry.
    match fs.commit_file(&out, target_dir, &temp, target_dir, name) {
        Ok(_) => Ok(()),
        Err(first_err) => {
            if fs.remove(target_dir, name).is_ok()
                && fs
                    .commit_file(&out, target_dir, &temp, target_dir, name)
                    .is_ok()
            {
                return Ok(());
            }
            let _ = fs.remove_open_file(out, target_dir, &temp);
            Err(install_at(&final_path)(first_err))
        }
    }
}

enum DirRef<'a, D> {
    Borrowed(&'a D),
    Owned(D),
}

impl<D> DirRef<'_, D> {
    fn get(&self) -> &D {
        match self {
            DirRef::Borrowed(d) => d,
            DirRef::Owned(d) => d,
        }
    }
}

fn ensure_rel_dir<'a, F: Fs>(
    fs: &F,
    root: &'a F::Dir,
    root_path: &Path,
    segments: &[&str],
) -> Result<DirRef<'a, F::Dir>, RepairError> {
    let mut cur = DirRef::Borrowed(root);
    let mut path = root_path.to_owned();
    for segment in segments {
        path.push(segment);
        let next = match fs.open_dir(cur.get(), segment) {
            Ok(d) => d,
            Err(FsError::NotFound) => match fs.create_dir(cur.get(), segment) {
                Ok(d) => d,
                Err(FsError::Exists) => {
                    fs.open_dir(cur.get(), segment).map_err(install_at(&path))?
                }
                Err(e) => return Err(install_at(&path)(e)),
            },
            Err(FsError::Unsafe) => {
                // A file or reparse point at a needed subfolder: remove it
                // without following and create the real folder.
                fs.remove(cur.get(), segment).map_err(install_at(&path))?;
                fs.create_dir(cur.get(), segment)
                    .map_err(install_at(&path))?
            }
            Err(e) => return Err(install_at(&path)(e)),
        };
        cur = DirRef::Owned(next);
    }
    Ok(cur)
}

fn open_rel_str_dir<'a, F: Fs>(
    fs: &F,
    root: &'a F::Dir,
    root_path: &Path,
    segments: &[&str],
) -> Result<DirRef<'a, F::Dir>, RepairError> {
    let mut cur = DirRef::Borrowed(root);
    let mut path = root_path.to_owned();
    for segment in segments {
        path.push(segment);
        let next = fs.open_dir(cur.get(), segment).map_err(install_at(&path))?;
        cur = DirRef::Owned(next);
    }
    Ok(cur)
}

fn open_rel_dir<'a, F: Fs>(
    fs: &F,
    root: &'a F::Dir,
    segments: &[String],
) -> Option<DirRef<'a, F::Dir>> {
    let mut cur = DirRef::Borrowed(root);
    for segment in segments {
        let next = fs.open_dir(cur.get(), segment).ok()?;
        cur = DirRef::Owned(next);
    }
    Some(cur)
}

fn join_rel(base: &Path, segments: &[String]) -> PathBuf {
    segments.iter().fold(base.to_owned(), |p, s| p.join(s))
}

fn send_progress(events: Option<&mpsc::Sender<Event>>, progress: Progress) {
    if let Some(tx) = events {
        let _ = tx.try_send(Event::Progress(progress));
    }
}

fn install_at(path: &Path) -> impl Fn(FsError) -> RepairError + '_ {
    move |e| match e {
        FsError::Unsafe => RepairError::Install(InstallError::Unsafe {
            path: path.to_owned(),
        }),
        other => RepairError::Install(InstallError::Io {
            path: path.to_owned(),
            message: other.to_string(),
        }),
    }
}

fn map_evidence_error(e: LaunchError) -> RepairError {
    if e.needs_repair() {
        RepairError::NeedsReinstall(e.to_string())
    } else {
        match e {
            LaunchError::Trust(t) => RepairError::Trust(t),
            LaunchError::Install(i) => RepairError::Install(i),
            LaunchError::Io { path, message } => RepairError::Io { path, message },
            other => RepairError::NeedsReinstall(other.to_string()),
        }
    }
}
