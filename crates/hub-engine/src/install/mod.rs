//! Activating a build and keeping the Hub index (#12; ADR 0004, "Library and
//! product folders", "The Hub index" and "Safe path handling").
//!
//! ```text
//! <Library>\<ProductId>\
//!   receipt.json        the active build (untrusted; launching checks the build's evidence)
//!   builds\<buildId>\   immutable build trees, each with its signed `.hub\` evidence
//!   staging\            downloads (#11)
//! <state>\locks\        per-product lock files (and the index's)
//! <state>\index\        index.json
//! ```
//!
//! - **Activating** ([`Machine::activate`]) takes a build [`stage`](crate::download::stage)
//!   verified, under the product's lock. It builds `builds\~<buildId>\`
//!   beside the others, each file hard-linked from the previous build where
//!   it is unchanged, else hard-linked or moved from staging, else copied once
//!   the free space is checked, and every file hashed again where it lands.
//!   It writes the `.hub\` evidence, renames the folder to `builds\<buildId>\`
//!   and then switches `receipt.json` by renaming a flushed new file over it.
//!   That rename is the commit: a failure before it leaves the old build
//!   active and untouched.
//! - **No build file is written in place:** a file is only ever created new,
//!   linked, moved or removed. Hard-linked files share their bytes.
//! - **Old builds** stay until the new one is committed and nothing is using
//!   them. Whether this hub is running one is an input ([`Machine::activate`]
//!   and [`Machine::collect_old_builds`] take the running builds; launching,
//!   #13, knows them: [`crate::launch::RunningBuilds`]). Before removing any
//!   build folder, the engine also probes it on disk ([`build_in_use`], #69)
//!   so a build started by another Windows user or before a hub restart is
//!   kept whole. A pinned rename to `builds\~trash-<buildId>` closes the
//!   old path before a final probe and recursive removal. A later collection
//!   retries leftover trash.
//! - **Links are never followed:** every operation goes through [`fs::Fs`],
//!   from a handle to the folder above. A link or reparse point where the
//!   engine writes is refused ([`InstallError::Unsafe`]); one in a build or
//!   in staging is never used as a source, and is removed without being
//!   followed.
//! - **No elevation:** every operation here is one a standard user may do in
//!   the Library and `state\` with the ACLs setup gives them (#34). Nothing
//!   here changes a security descriptor, enables a privilege or asks for UAC.
//!   `state\`, `state\index\` and `state\locks\` belong to setup, so the
//!   engine never creates them.

pub mod fs;
mod index;
mod receipt;
mod reuse;

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::descriptor::FileEntry;
use crate::digest::Blake3Digest;
use crate::download::StagedBuild;
use crate::id::{BuildId, ProductId};
use crate::record::ReleaseRecord;
use crate::trust::{AcceptedRelease, Evidence, state::MAX_ROOTS};
use fs::{EntryKind, FileMeta, Fs, FsError, OsFs};

pub use fs::Durability;

pub use index::{HubIndex, INDEX_FILE, IndexedProduct, MAX_INDEX_ENTRIES};
pub use receipt::{MAX_RECEIPT_LEN, RECEIPT_FILE, Receipt};

const BUILDS: &str = "builds";
const STAGING: &str = "staging";
/// Where #11 puts the finished files inside `staging\<descriptor>\`.
const STAGED_FILES: &str = "build";
const HUB: &str = crate::descriptor::HUB_FOLDER;
const LOCKS: &str = "locks";
const INDEX_DIR: &str = "index";
const INDEX_LOCK: &str = "index.lock";
/// A build folder being filled: `~` is outside the build ID alphabet, so it
/// never names a real build.
const PENDING: char = '~';
/// A retired build, outside the build ID alphabet even after a crash.
const TRASH: &str = "~trash-";
/// Free space kept back beyond what a copy needs.
pub const SPACE_RESERVE: u64 = 64 * 1024 * 1024;
/// The entry limit for [`Machine::build_size`] and [`build_in_use`].
pub const MAX_SIZE_ENTRIES: usize = 200_000;
/// How often, and how long apart, the finished build folder's rename is
/// tried again (an antivirus scan may hold a file in it for a moment).
const RENAME_RETRIES: u32 = 10;
const RENAME_RETRY_WAIT: Duration = Duration::from_millis(100);
/// How long to wait for another hub to finish with the index.
const INDEX_LOCK_WAIT: Duration = Duration::from_secs(10);
/// How long a product's lock is tried before it counts as held. On Unix, a
/// process another thread is starting holds a copy of every open lock file
/// between `fork` and `exec`, so a lock just released can look held for a
/// moment.
const PRODUCT_LOCK_WAIT: Duration = Duration::from_millis(500);

/// Why a product operation failed.
#[derive(Debug, Error)]
pub enum InstallError {
    /// `state\` or one of its folders is missing or isn't safe. Setup makes
    /// them with their ACLs, so running it again repairs them.
    #[error("{path:?} is missing or unusable ({reason}); run BuildMed Hub's setup again")]
    State { path: PathBuf, reason: String },
    /// Another operation on this product is running (in this hub or another
    /// user's).
    #[error("another operation on this product is running")]
    Busy,
    /// A lock file another user locked at creation: setup repairs `state\`.
    #[error("the lock file {path:?} can't be used ({message}); run BuildMed Hub's setup again")]
    LockUnavailable { path: PathBuf, message: String },
    #[error("the lock held is for another product")]
    WrongLock,
    #[error("the signed evidence isn't for the staged build")]
    EvidenceMismatch,
    #[error("the build wasn't staged in this product's staging folder")]
    StagingElsewhere,
    #[error("this build is already the active one")]
    AlreadyActive,
    #[error("build {build} is in use, so it can't be replaced")]
    BuildInUse { build: BuildId },
    /// A link, reparse point or unexpected entry where the engine works.
    #[error("{path:?} is a link, a reparse point or an unexpected entry, so it is refused")]
    Unsafe { path: PathBuf },
    #[error("{needed} bytes are needed (plus a reserve) but only {available} are free")]
    NoSpace { needed: u64, available: u64 },
    /// No source holds this descriptor file with the right content: staging
    /// was damaged or removed. Download again.
    #[error("{path}: no verified copy of this file is available")]
    Missing { path: String },
    /// The receipt is unreadable, so the active build isn't known.
    #[error("{path:?}: {message}")]
    BadReceipt { path: PathBuf, message: String },
    #[error("{path:?}: {message}")]
    Io { path: PathBuf, message: String },
}

fn at(path: &Path) -> impl Fn(FsError) -> InstallError + '_ {
    move |e| match e {
        FsError::Unsafe => InstallError::Unsafe {
            path: path.to_owned(),
        },
        other => InstallError::Io {
            path: path.to_owned(),
            message: other.to_string(),
        },
    }
}

fn io_at(path: &Path) -> impl Fn(std::io::Error) -> InstallError + '_ {
    move |e| InstallError::Io {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

/// Proof that this hub holds a product's activation lock. Dropping it releases
/// the lock.
///
/// Take it for [`Machine::activate`], [`Machine::collect_old_builds`] and
/// launching, not while downloading or staging, so players can still launch
/// the installed build during an update. A separate staging lock (#20) will
/// keep concurrent updates of one product apart.
#[derive(Debug)]
pub struct ProductLock {
    product: ProductId,
    _file: File,
}

impl ProductLock {
    pub fn product(&self) -> &ProductId {
        &self.product
    }
}

/// Why an old build was kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptBecause {
    /// This hub tracks a running product in this build.
    Running,
    /// The filesystem reports a user of this build, possibly just a scanner.
    InUse,
    /// Probing or removing it failed (for example, an inaccessible subfolder
    /// or a file opened after the probe). It is never the active build, and
    /// is tried again by the next collection.
    Failed(String),
    /// The receipt switch away from it may not be on disk yet
    /// ([`Durability::Uncertain`]): a power cut could make it active again.
    /// A later collection removes it once it has flushed the receipt.
    DurabilityUncertain,
}

/// What [`Machine::collect_old_builds`] did, by folder name in `builds\`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    pub removed: Vec<String>,
    pub kept: Vec<(String, KeptBecause)>,
}

/// A committed activation.
#[derive(Debug)]
pub struct Activated {
    pub build: BuildId,
    /// Whether the receipt switch is known to be on disk. When it is
    /// [`Durability::Uncertain`], the previous build is kept
    /// ([`KeptBecause::DurabilityUncertain`]), since a power cut could
    /// still make it the active one.
    pub durability: Durability,
    /// The build the receipt named before, if it named one.
    pub previous: Option<BuildId>,
    /// Files hard-linked from the previous build.
    pub linked_from_previous: usize,
    /// Files hard-linked or moved from staging.
    pub from_staging: usize,
    /// Files copied because no link or move worked.
    pub copied: usize,
    /// Old builds removed or kept after the commit.
    pub collected: Collected,
    /// Work after the commit that failed and will be retried: removing
    /// staging, collecting old builds, updating the index.
    pub warnings: Vec<String>,
}

/// Why a folder in a Library wasn't indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// A link or reparse point, never followed.
    Unsafe,
    /// Its name isn't a product ID.
    NotAProduct,
    NoReceipt,
    BadReceipt(String),
    /// Its receipt names another product.
    WrongProduct,
    /// Its receipt names another folder or volume: it was copied or moved.
    Moved,
    /// The product is already indexed from another Library.
    Duplicate,
    /// The Library itself couldn't be opened (a missing drive, say).
    LibraryUnavailable(String),
}

/// A folder the index rebuild left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub library: String,
    pub name: String,
    pub reason: SkipReason,
}

/// The Hub index as read, or as rebuilt when it was lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedIndex {
    pub index: HubIndex,
    pub rebuilt: bool,
    pub skipped: Vec<Skipped>,
}

/// A receipt as found on disk.
enum ReceiptState {
    Missing,
    Bad(String),
    /// A valid receipt for another product.
    Wrong(ProductId),
    Valid(Receipt),
}

/// The machine's product state: `state\` and the known Libraries.
pub struct Machine<F: Fs = OsFs> {
    fs: F,
    state: PathBuf,
    libraries: Vec<PathBuf>,
}

impl Machine<OsFs> {
    /// `state` is `%ProgramData%\BuildMed\Hub\state`; `libraries` are the
    /// Libraries known without the index (the default one and the player's),
    /// searched when the index is rebuilt.
    pub fn new(state: impl Into<PathBuf>, libraries: Vec<PathBuf>) -> Self {
        Self::with_fs(OsFs, state, libraries)
    }
}

impl<F: Fs> Machine<F> {
    pub fn with_fs(fs: F, state: impl Into<PathBuf>, libraries: Vec<PathBuf>) -> Self {
        Self {
            fs,
            state: state.into(),
            libraries,
        }
    }

    pub fn fs(&self) -> &F {
        &self.fs
    }

    /// The Libraries known without the index, as given to [`Machine::new`].
    pub fn libraries(&self) -> &[PathBuf] {
        &self.libraries
    }

    // ---- Locks ----

    /// Takes the product's lock in `state\locks\`, or fails with
    /// [`InstallError::Busy`] if someone holds it: at once on Windows, and
    /// after [`PRODUCT_LOCK_WAIT`] on Unix.
    pub fn lock(&self, product: &ProductId) -> Result<ProductLock, InstallError> {
        let file = self.lock_file(&format!("product-{product}.lock"))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(ProductLock {
                        product: product.clone(),
                        _file: file,
                    });
                }
                Err(TryLockError::WouldBlock)
                    if cfg!(unix) && start.elapsed() < PRODUCT_LOCK_WAIT =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock) => return Err(InstallError::Busy),
                Err(TryLockError::Error(e)) => {
                    return Err(InstallError::LockUnavailable {
                        path: self.state.join(LOCKS),
                        message: e.to_string(),
                    });
                }
            }
        }
    }

    fn lock_file(&self, name: &str) -> Result<File, InstallError> {
        let locks = self.state_dir(LOCKS)?;
        let path = self.state.join(LOCKS).join(name);
        self.fs
            .open_lock_file(&locks, name)
            .map_err(|e| InstallError::LockUnavailable {
                path,
                message: e.to_string(),
            })
    }

    /// Waits (briefly) for the index lock: index updates are short.
    fn lock_index(&self) -> Result<File, InstallError> {
        let file = self.lock_file(INDEX_LOCK)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if start.elapsed() < INDEX_LOCK_WAIT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => return Err(InstallError::Busy),
                Err(TryLockError::Error(e)) => {
                    return Err(InstallError::LockUnavailable {
                        path: self.state.join(LOCKS).join(INDEX_LOCK),
                        message: e.to_string(),
                    });
                }
            }
        }
    }

    fn state_dir(&self, name: &str) -> Result<F::Dir, InstallError> {
        let state_err = |path: PathBuf| {
            move |e: FsError| InstallError::State {
                path,
                reason: e.to_string(),
            }
        };
        let state = self
            .fs
            .open_path(&self.state)
            .map_err(state_err(self.state.clone()))?;
        self.fs
            .open_dir(&state, name)
            .map_err(state_err(self.state.join(name)))
    }

    // ---- Receipts ----

    /// The product's receipt in `library`, or `None` if it has none.
    pub fn receipt(
        &self,
        library: &Path,
        product: &ProductId,
    ) -> Result<Option<Receipt>, InstallError> {
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let path = library.join(product.as_str());
        let dir = match self.fs.open_dir(&lib, product.as_str()) {
            Ok(dir) => dir,
            Err(FsError::NotFound) => return Ok(None),
            Err(e) => return Err(at(&path)(e)),
        };
        match self.read_receipt(&dir, &path, product)? {
            ReceiptState::Missing => Ok(None),
            ReceiptState::Valid(r) => Ok(Some(r)),
            ReceiptState::Bad(message) => Err(InstallError::BadReceipt {
                path: path.join(RECEIPT_FILE),
                message,
            }),
            ReceiptState::Wrong(other) => Err(InstallError::BadReceipt {
                path: path.join(RECEIPT_FILE),
                message: format!("it is for product {other}"),
            }),
        }
    }

    fn read_receipt(
        &self,
        dir: &F::Dir,
        dir_path: &Path,
        product: &ProductId,
    ) -> Result<ReceiptState, InstallError> {
        let path = dir_path.join(RECEIPT_FILE);
        let bytes = match self.fs.open_read(dir, RECEIPT_FILE) {
            Ok((file, _)) => read_limited(file, MAX_RECEIPT_LEN).map_err(io_at(&path))?,
            Err(FsError::NotFound) => return Ok(ReceiptState::Missing),
            Err(e) => return Err(at(&path)(e)),
        };
        Ok(match Receipt::parse(&bytes) {
            Ok(r) if r.product() == product => ReceiptState::Valid(r),
            Ok(r) => ReceiptState::Wrong(r.product().clone()),
            Err(e) => ReceiptState::Bad(e.to_string()),
        })
    }

    // ---- Activating ----

    /// Creates the product's folder and its `staging\` in `library` if they
    /// are missing, refusing links, and returns the path to pass to
    /// [`stage`](crate::download::stage).
    pub fn prepare_staging(
        &self,
        lock: &ProductLock,
        library: &Path,
    ) -> Result<PathBuf, InstallError> {
        let product = lock.product();
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let product_path = library.join(product.as_str());
        let product_dir = self.open_or_create(&lib, product.as_str(), &product_path)?;
        let staging = product_path.join(STAGING);
        self.open_or_create(&product_dir, STAGING, &staging)?;
        Ok(staging)
    }

    /// Removes the staging folder of the descriptor `digest` from the
    /// product's `staging\` in `library`, through the file-access seam: a
    /// cancelled download's partial files. Nothing to remove is not an error.
    pub fn discard_staging(
        &self,
        lock: &ProductLock,
        library: &Path,
        digest: Blake3Digest,
    ) -> Result<(), InstallError> {
        let product = lock.product();
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let product_path = library.join(product.as_str());
        let product_dir = match self.fs.open_dir(&lib, product.as_str()) {
            Ok(dir) => dir,
            Err(FsError::NotFound) => return Ok(()),
            Err(e) => return Err(at(&product_path)(e)),
        };
        match self.remove_staged(&product_dir, digest) {
            Ok(()) | Err(FsError::NotFound) => Ok(()),
            Err(e) => Err(at(&product_path.join(STAGING))(e)),
        }
    }

    /// Makes `staged` the product's active build in `library`.
    ///
    /// `accepted` is what [`Trust::accept`](crate::trust::Trust::accept)
    /// returned for this release: its evidence, exactly as checked, is kept
    /// in the build's `.hub\` folder for offline launches. `running` lists
    /// the builds the product is running from: they are kept.
    pub fn activate(
        &self,
        lock: &ProductLock,
        library: &Path,
        staged: &StagedBuild,
        accepted: &AcceptedRelease,
        running: &[BuildId],
    ) -> Result<Activated, InstallError> {
        self.activate_inner(lock, library, staged, accepted, running, false)
    }

    /// Like [`Machine::activate`], but allows replacing the currently active
    /// build when it has the same build ID (used when Repair must reinstall a
    /// build whose `.hub\` evidence or receipt was damaged). Refuses if the
    /// build is in `running`.
    pub fn reactivate(
        &self,
        lock: &ProductLock,
        library: &Path,
        staged: &StagedBuild,
        accepted: &AcceptedRelease,
        running: &[BuildId],
    ) -> Result<Activated, InstallError> {
        self.activate_inner(lock, library, staged, accepted, running, true)
    }

    fn activate_inner(
        &self,
        lock: &ProductLock,
        library: &Path,
        staged: &StagedBuild,
        accepted: &AcceptedRelease,
        running: &[BuildId],
        replace_active: bool,
    ) -> Result<Activated, InstallError> {
        let record = staged.record();
        let product = record.product();
        if lock.product() != product {
            return Err(InstallError::WrongLock);
        }
        check_evidence(staged, accepted)?;
        let evidence = accepted.evidence();
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let digest = record.descriptor().blake3();
        let product_path = library.join(product.as_str());
        if staged.dir() != product_path.join(STAGING).join(digest.to_string()) {
            return Err(InstallError::StagingElsewhere);
        }
        let product_dir = self.open_or_create(&lib, product.as_str(), &product_path)?;
        let builds_path = product_path.join(BUILDS);
        let builds = self.open_or_create(&product_dir, BUILDS, &builds_path)?;
        self.remove_temporaries(&product_dir, RECEIPT_FILE);

        let previous = match self.read_receipt(&product_dir, &product_path, product)? {
            ReceiptState::Valid(r) => Some(r.build().clone()),
            ReceiptState::Missing | ReceiptState::Bad(_) | ReceiptState::Wrong(_) => None,
        };
        let build = record.build_id();
        let replacing_same = previous.as_ref() == Some(build);
        if replacing_same && !replace_active {
            return Err(InstallError::AlreadyActive);
        }
        if running.contains(build) {
            return Err(InstallError::BuildInUse {
                build: build.clone(),
            });
        }
        // A previous switch away from this target may not have reached
        // disk (#77). Flush the receipt before moving the target aside.
        let pending = format!("{PENDING}{build}");
        let pending_path = builds_path.join(&pending);
        let target_path = builds_path.join(build.as_str());
        let target_error = |e| match e {
            FsError::InUse => InstallError::BuildInUse {
                build: build.clone(),
            },
            other => at(&target_path)(other),
        };
        if !replacing_same {
            let target = self
                .open_for_removal(&builds, build.as_str())
                .map_err(target_error)?;
            if target.is_some() && previous.is_some() {
                self.fs
                    .sync_file(&product_dir, RECEIPT_FILE)
                    .map_err(|e| InstallError::Io {
                        path: product_path.join(RECEIPT_FILE),
                        message: format!(
                            "the receipt can't be flushed, so build {build} is kept: {e}"
                        ),
                    })?;
            }
            // A pending name can also be leftover trash (build ID "trash-...").
            if let Some(dir) = self
                .open_for_removal(&builds, &pending)
                .map_err(at(&pending_path))?
            {
                self.remove_build(&builds, &pending, dir)
                    .map_err(at(&pending_path))?;
            }
            if let Some(dir) = target {
                self.remove_build(&builds, build.as_str(), dir)
                    .map_err(target_error)?;
            }
        } else {
            // Check before doing work that the active build being replaced
            // isn't open in another user's session or surviving process (#69).
            match self.fs.open_dir(&builds, build.as_str()) {
                Ok(dir) => {
                    if build_in_use(&self.fs, &dir).map_err(target_error)? {
                        return Err(InstallError::BuildInUse {
                            build: build.clone(),
                        });
                    }
                }
                Err(FsError::NotFound) => {}
                Err(e) => return Err(target_error(e)),
            }
            if let Some(dir) = self
                .open_for_removal(&builds, &pending)
                .map_err(at(&pending_path))?
            {
                self.remove_build(&builds, &pending, dir)
                    .map_err(at(&pending_path))?;
            }
        }

        // Pinned from here until the receipt is switched: nobody else can
        // rename, delete or replace the build folder, and it is renamed into
        // place through this handle, never found again by name (#77).
        let pending_dir = self
            .fs
            .create_dir_pinned(&builds, &pending)
            .map_err(at(&pending_path))?;
        // Undoes everything before the commit: the folder is removed through
        // its pinned handle, so nothing else that has come to be at its name
        // is ever touched.
        let undo = |pending_dir: F::Dir, name: &str| {
            let _ = self.fs.remove_open_dir(pending_dir, &builds, name);
        };
        let filled = self.fill(Fill {
            target: &pending_dir,
            target_path: &pending_path,
            product_dir: &product_dir,
            builds: &builds,
            previous: previous.as_ref(),
            digest,
            staged,
            evidence,
        });
        let counts = match filled {
            Ok(counts) => counts,
            Err(e) => {
                undo(pending_dir, &pending);
                return Err(e);
            }
        };
        // The new receipt is written, flushed and held open before the folder
        // is renamed, so nothing after the rename but the switch can fail.
        let new_receipt = self
            .receipt_for(&product_dir, &product_path, product, build, digest)
            .and_then(|receipt| {
                let bytes = receipt.to_bytes();
                let file = self.write_pending(&product_dir, &product_path, RECEIPT_FILE, &bytes)?;
                Ok((receipt, file))
            });
        let (receipt, new_receipt) = match new_receipt {
            Ok(r) => r,
            Err(e) => {
                undo(pending_dir, &pending);
                return Err(e);
            }
        };
        // When replacing the same build ID in place, probe it once more for
        // open files (#69) before moving the damaged active folder aside so
        // the new pinned folder can take its name.
        let aside = if replacing_same {
            let in_use = match self.fs.open_dir(&builds, build.as_str()) {
                Ok(dir) => build_in_use(&self.fs, &dir),
                Err(FsError::NotFound) => Ok(false),
                Err(e) => Err(e),
            };
            match in_use {
                Ok(true) | Err(FsError::InUse) => {
                    self.discard_pending(&product_dir, new_receipt);
                    undo(pending_dir, &pending);
                    return Err(InstallError::BuildInUse {
                        build: build.clone(),
                    });
                }
                Err(e) => {
                    self.discard_pending(&product_dir, new_receipt);
                    undo(pending_dir, &pending);
                    return Err(at(&target_path)(e));
                }
                Ok(false) => {}
            }
            static ASIDE_COUNTER: AtomicU64 = AtomicU64::new(0);
            let backup = format!(
                "{PENDING}old-{build}-{}-{}",
                std::process::id(),
                ASIDE_COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let mut tries = 0;
            let moved = loop {
                match self.fs.rename(&builds, build.as_str(), &builds, &backup) {
                    Err(FsError::NotFound) => break Ok(None),
                    Err(FsError::Io(_)) if tries < RENAME_RETRIES => {
                        tries += 1;
                        std::thread::sleep(RENAME_RETRY_WAIT);
                    }
                    Ok(()) => break Ok(Some(backup)),
                    Err(e) => break Err(e),
                }
            };
            match moved {
                Ok(name) => name,
                Err(e) => {
                    self.discard_pending(&product_dir, new_receipt);
                    undo(pending_dir, &pending);
                    return Err(target_error(e));
                }
            }
        } else {
            None
        };
        let restore_aside = |err: InstallError| -> InstallError {
            if let Some(backup) = &aside
                && let Err(restore_err) = self.fs.rename(&builds, backup, &builds, build.as_str())
            {
                return InstallError::Io {
                    path: builds_path.join(build.as_str()),
                    message: format!(
                        "{err}; restoring previous build from {backup:?} also failed: {restore_err}"
                    ),
                };
            }
            err
        };
        // Every handle inside the new build is closed by now: Windows won't
        // rename a folder with files open in it. A scanner briefly holding a
        // file inside is waited out rather than losing the whole fill.
        let mut tries = 0;
        let renamed = loop {
            let to = build.as_str();
            match self
                .fs
                .rename_open_dir(&pending_dir, &builds, &pending, &builds, to)
            {
                Err(FsError::Io(_) | FsError::InUse) if tries < RENAME_RETRIES => {
                    tries += 1;
                    std::thread::sleep(RENAME_RETRY_WAIT);
                }
                other => break other,
            }
        };
        if let Err(e) = renamed {
            self.discard_pending(&product_dir, new_receipt);
            undo(pending_dir, &pending);
            return Err(restore_aside(at(&builds_path.join(build.as_str()))(e)));
        }
        // On Unix the folder's new name must be on disk before the receipt
        // names it (Windows does nothing here: NTFS journals in order).
        if let Err(e) = self.fs.sync_dir(&builds) {
            self.discard_pending(&product_dir, new_receipt);
            undo(pending_dir, build.as_str());
            return Err(restore_aside(at(&builds_path)(e)));
        }

        // The commit: the new receipt, renamed over the old one by its handle.
        let durability =
            match self.commit_pending(&product_dir, &product_path, new_receipt, RECEIPT_FILE) {
                Ok(d) => d,
                Err(e) => {
                    undo(pending_dir, build.as_str());
                    return Err(restore_aside(e));
                }
            };
        drop(pending_dir);

        // After the commit, failures are only warnings: each step is retried
        // by the next activation, collection or index read.
        let mut warnings = Vec::new();
        if let Err(e) = self.remove_staged(&product_dir, digest) {
            warnings.push(format!("removing staging: {e}"));
        }
        let collected = match &durability {
            // A power cut could still bring the old receipt back, so the
            // build it names stays; the next collection removes it.
            Durability::Uncertain(why) => {
                warnings.push(format!(
                    "the switch to build {build} may not be on disk yet ({why}); the previous build is kept"
                ));
                Collected {
                    removed: Vec::new(),
                    kept: previous
                        .iter()
                        .map(|p| (p.to_string(), KeptBecause::DurabilityUncertain))
                        .collect(),
                }
            }
            Durability::Durable => match self.collect_in(&builds, build, running) {
                Ok(c) => c,
                Err(e) => {
                    warnings.push(format!("removing old builds: {e}"));
                    Collected::default()
                }
            },
        };
        let library_text = self
            .fs
            .path_of(&lib)
            .map_err(at(library))
            .and_then(|p| text_path(&p));
        let indexed = library_text.and_then(|library| {
            self.update_index(|index| {
                index.set_product(IndexedProduct {
                    product: product.clone(),
                    library,
                    build: build.clone(),
                    volume: receipt.volume().to_owned(),
                })
            })
        });
        if let Err(e) = indexed {
            warnings.push(format!("updating the Hub index: {e}"));
        }
        Ok(Activated {
            build: build.clone(),
            durability,
            previous,
            linked_from_previous: counts.linked_from_previous,
            from_staging: counts.from_staging,
            copied: counts.copied,
            collected,
            warnings,
        })
    }

    fn receipt_for(
        &self,
        product_dir: &F::Dir,
        product_path: &Path,
        product: &ProductId,
        build: &BuildId,
        digest: Blake3Digest,
    ) -> Result<Receipt, InstallError> {
        let canonical = self.fs.path_of(product_dir).map_err(at(product_path))?;
        Ok(Receipt::new(
            product.clone(),
            text_path(&canonical)?,
            self.fs.volume_id(product_dir).map_err(at(product_path))?,
            build.clone(),
            digest,
        ))
    }

    fn open_or_create(
        &self,
        parent: &F::Dir,
        name: &str,
        path: &Path,
    ) -> Result<F::Dir, InstallError> {
        match self.fs.open_dir(parent, name) {
            Err(FsError::NotFound) => match self.fs.create_dir(parent, name) {
                // Someone else made it in between: open what they made.
                Err(FsError::Exists) => self.fs.open_dir(parent, name),
                other => other,
            },
            other => other,
        }
        .map_err(at(path))
    }

    /// Places every file of the build and its evidence in `target`.
    fn fill(&self, f: Fill<'_, F>) -> Result<Counts, InstallError> {
        let descriptor = f.staged.descriptor();
        let evidence_len = evidence_len(f.evidence, f.staged);
        self.check_space(f.target, f.target_path, evidence_len)?;

        // Sources are used only where every folder down to them opens without
        // a link; a missing or unsafe source folder is simply not a source.
        let previous = f
            .previous
            .and_then(|b| self.fs.open_dir(f.builds, b.as_str()).ok());
        let staging = self
            .fs
            .open_dir(f.product_dir, STAGING)
            .and_then(|d| self.fs.open_dir(&d, &f.digest.to_string()))
            .and_then(|d| self.fs.open_dir(&d, STAGED_FILES))
            .ok();
        let mut trees = Trees {
            target: Tree::new(Some(f.target)),
            previous: Tree::new(previous.as_ref()),
            staging: Tree::new(staging.as_ref()),
        };
        let mut counts = Counts::default();
        for entry in descriptor.files() {
            let segments: Vec<&str> = entry.path().segments().collect();
            let (name, parents) = segments.split_last().expect("a path has a segment");
            let target_path = parents
                .iter()
                .fold(f.target_path.to_owned(), |p, s| p.join(s));
            let target = trees.target.ensure(&self.fs, parents, &target_path)?;
            let previous = trees.previous.open(&self.fs, parents);
            let staging = trees.staging.open(&self.fs, parents);
            let sources = Sources { previous, staging };
            let how = self.place(entry, name, target, &target_path, sources, evidence_len)?;
            match how {
                Placed::LinkedFromPrevious => counts.linked_from_previous += 1,
                Placed::FromStaging => counts.from_staging += 1,
                Placed::Copied => counts.copied += 1,
            }
        }

        self.write_evidence(f.target, f.target_path, f.staged, f.evidence)?;
        for dir in trees.target.all() {
            self.fs.sync_dir(dir).map_err(at(f.target_path))?;
        }
        Ok(counts)
    }

    /// Puts one descriptor file at `name` in `target`, from the first source
    /// that works, and checks it where it lands.
    /// `reserve` is what is still to be written after the files (the
    /// evidence and the receipt), so a copy never takes their room (#77).
    fn place(
        &self,
        entry: &FileEntry,
        name: &str,
        target: &F::Dir,
        target_path: &Path,
        sources: Sources<'_, F::Dir>,
        reserve: u64,
    ) -> Result<Placed, InstallError> {
        let Sources { previous, staging } = sources;
        let path = target_path.join(name);
        let usable = |dir: &F::Dir| {
            self.fs
                .open_read(dir, name)
                .is_ok_and(|(_, meta)| fits(&meta, entry))
        };
        // A link or move that lands the wrong bytes is undone, and the next
        // source is tried.
        let landed = |placed: Result<(), FsError>| -> Result<bool, InstallError> {
            if placed.is_err() {
                return Ok(false);
            }
            if self.verify(target, name, entry).map_err(at(&path))? {
                return Ok(true);
            }
            self.fs.remove(target, name).map_err(at(&path))?;
            Ok(false)
        };
        // The previous build's file is hashed before it is linked, not only
        // after: a running product may hold it without FILE_SHARE_DELETE, and
        // then a link to the wrong bytes couldn't be removed again.
        let previous = previous.filter(|d| self.verify(d, name, entry).unwrap_or(false));
        if let Some(prev) = previous
            && landed(self.fs.hard_link(prev, name, target, name))?
        {
            return Ok(Placed::LinkedFromPrevious);
        }
        if let Some(stage) = staging.filter(|d| usable(d)) {
            if landed(self.fs.hard_link(stage, name, target, name))? {
                return Ok(Placed::FromStaging);
            }
            if landed(self.fs.rename(stage, name, target, name))? {
                return Ok(Placed::FromStaging);
            }
        }
        // Copy from whichever still holds the file; the copy is hashed as it
        // is written.
        for source in [previous, staging].into_iter().flatten() {
            let Ok((file, meta)) = self.fs.open_read(source, name) else {
                continue;
            };
            if meta.len != entry.length() {
                continue;
            }
            self.check_space(target, target_path, entry.length().saturating_add(reserve))?;
            if self
                .copy_verified(file, target, name, entry)
                .map_err(at(&path))?
            {
                return Ok(Placed::Copied);
            }
        }
        Err(InstallError::Missing {
            path: entry.path().to_string(),
        })
    }

    /// Whether the file at `name` is exactly the descriptor's.
    fn verify(&self, dir: &F::Dir, name: &str, entry: &FileEntry) -> Result<bool, FsError> {
        let (file, meta) = self.fs.open_read(dir, name)?;
        if !fits(&meta, entry) {
            return Ok(false);
        }
        Ok(hash_exact(file, entry.length()).map_err(FsError::Io)? == Some(entry.blake3()))
    }

    /// Copies `source` to a new file, hashing as it goes; removes the copy
    /// and returns `false` if the bytes aren't the descriptor's.
    fn copy_verified(
        &self,
        source: File,
        dir: &F::Dir,
        name: &str,
        entry: &FileEntry,
    ) -> Result<bool, FsError> {
        let mut out = self.fs.create_new(dir, name, entry.executable())?;
        let mut hasher = blake3::Hasher::new();
        let mut reader = source.take(entry.length().saturating_add(1));
        let mut buf = vec![0u8; 1 << 20];
        let mut copied = 0u64;
        let result = (|| -> std::io::Result<()> {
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
        drop(out);
        let good = result.is_ok()
            && copied == entry.length()
            && Blake3Digest::from(*hasher.finalize().as_bytes()) == entry.blake3();
        if !good {
            self.fs.remove(dir, name)?;
            result.map_err(FsError::Io)?;
        }
        Ok(good)
    }

    pub(crate) fn check_space(
        &self,
        dir: &F::Dir,
        path: &Path,
        needed: u64,
    ) -> Result<(), InstallError> {
        let available = self.fs.free_space(dir).map_err(at(path))?;
        if available < needed.saturating_add(SPACE_RESERVE) {
            return Err(InstallError::NoSpace { needed, available });
        }
        Ok(())
    }

    /// Writes ADR 0004's `.hub\` evidence: the record, the descriptor, the key
    /// authorisation and the root chain, and nothing else.
    fn write_evidence(
        &self,
        target: &F::Dir,
        target_path: &Path,
        staged: &StagedBuild,
        evidence: &Evidence,
    ) -> Result<(), InstallError> {
        let hub_path = target_path.join(HUB);
        let hub = self.fs.create_dir(target, HUB).map_err(at(&hub_path))?;
        let files: [(&str, &[u8]); 5] = [
            ("release.json", &evidence.record.bytes),
            ("release.sig", &evidence.record.signature),
            ("descriptor.json", staged.descriptor_bytes()),
            ("key-auth.json", &evidence.key_auth.bytes),
            ("key-auth.sig", &evidence.key_auth.signature),
        ];
        for (name, bytes) in files {
            self.write_new(&hub, &hub_path, name, bytes)?;
        }
        let roots_path = hub_path.join("roots");
        let roots = self.fs.create_dir(&hub, "roots").map_err(at(&roots_path))?;
        for (i, root) in evidence.roots.iter().enumerate() {
            let version = i + 1;
            self.write_new(&roots, &roots_path, &format!("{version}.json"), &root.bytes)?;
            self.write_new(
                &roots,
                &roots_path,
                &format!("{version}.sig"),
                &root.signature,
            )?;
        }
        for dir in [&roots, &hub] {
            self.fs.sync_dir(dir).map_err(at(&hub_path))?;
        }
        Ok(())
    }

    fn write_new(
        &self,
        dir: &F::Dir,
        dir_path: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), InstallError> {
        let path = dir_path.join(name);
        let mut file = self.fs.create_new(dir, name, false).map_err(at(&path))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(io_at(&path))
    }

    /// Replaces `name` with `bytes` all at once: a flushed new file renamed
    /// over it ("Writing protected files" in ADR 0004 uses the same pattern).
    fn replace_file(
        &self,
        dir: &F::Dir,
        dir_path: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<Durability, InstallError> {
        let new = self.write_pending(dir, dir_path, name, bytes)?;
        self.commit_pending(dir, dir_path, new, name)
    }

    /// Writes and flushes the file that will replace `name`, under a
    /// temporary name, and keeps it open: nobody else can change, rename or
    /// replace it before [`Self::commit_pending`] renames it by its handle.
    fn write_pending(
        &self,
        dir: &F::Dir,
        dir_path: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<PendingFile, InstallError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let temp = format!(
            "{name}{PENDING}{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = dir_path.join(&temp);
        let mut file = self.fs.create_new(dir, &temp, false).map_err(at(&path))?;
        if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            self.discard_pending(dir, PendingFile { file, temp });
            return Err(io_at(&path)(e));
        }
        Ok(PendingFile { file, temp })
    }

    /// Renames a file [`Self::write_pending`] made over `name`. An error means
    /// nothing changed; a rename whose flush failed is
    /// [`Durability::Uncertain`], since it has happened all the same.
    fn commit_pending(
        &self,
        dir: &F::Dir,
        dir_path: &Path,
        new: PendingFile,
        name: &str,
    ) -> Result<Durability, InstallError> {
        match self.fs.commit_file(&new.file, dir, &new.temp, dir, name) {
            Ok(durability) => Ok(durability),
            Err(e) => {
                self.discard_pending(dir, new);
                Err(at(&dir_path.join(name))(e))
            }
        }
    }

    fn discard_pending(&self, dir: &F::Dir, new: PendingFile) {
        // Through its handle: whatever else is at the name stays.
        let _ = self.fs.remove_open_file(new.file, dir, &new.temp);
    }

    /// Removes what [`Self::replace_file`] left after a crash.
    fn remove_temporaries(&self, dir: &F::Dir, name: &str) {
        let prefix = format!("{name}{PENDING}");
        if let Ok(entries) = self.fs.list(dir) {
            for e in entries.iter().filter(|e| e.name.starts_with(&prefix)) {
                let _ = self.fs.remove(dir, &e.name);
            }
        }
    }

    fn remove_staged(&self, product_dir: &F::Dir, digest: Blake3Digest) -> Result<(), FsError> {
        let staging = self.fs.open_dir(product_dir, STAGING)?;
        match self.fs.remove(&staging, &digest.to_string()) {
            Ok(()) | Err(FsError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    // ---- Old builds ----

    /// Removes every build of the product but the active one and those it is
    /// running from, along with anything else in `builds\`. Call it under the
    /// product's lock once the product exits (#13). Refuses if the receipt is
    /// unreadable, since then the active build isn't known.
    pub fn collect_old_builds(
        &self,
        lock: &ProductLock,
        library: &Path,
        running: &[BuildId],
    ) -> Result<Collected, InstallError> {
        let product = lock.product();
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let product_path = library.join(product.as_str());
        let product_dir = match self.fs.open_dir(&lib, product.as_str()) {
            Err(FsError::NotFound) => return Ok(Collected::default()),
            other => other.map_err(at(&product_path))?,
        };
        let active = match self.read_receipt(&product_dir, &product_path, product)? {
            ReceiptState::Valid(r) => r.build().clone(),
            ReceiptState::Missing => {
                return Err(InstallError::BadReceipt {
                    path: product_path.join(RECEIPT_FILE),
                    message: "there is no receipt".into(),
                });
            }
            ReceiptState::Bad(message) => {
                return Err(InstallError::BadReceipt {
                    path: product_path.join(RECEIPT_FILE),
                    message,
                });
            }
            ReceiptState::Wrong(other) => {
                return Err(InstallError::BadReceipt {
                    path: product_path.join(RECEIPT_FILE),
                    message: format!("it is for product {other}"),
                });
            }
        };
        let builds_path = product_path.join(BUILDS);
        let builds = match self.fs.open_dir(&product_dir, BUILDS) {
            Err(FsError::NotFound) => return Ok(Collected::default()),
            other => other.map_err(at(&builds_path))?,
        };
        // An activation whose receipt flush failed kept the build before it
        // (`KeptBecause::DurabilityUncertain`). Nothing says that flush has
        // happened since, so the receipt is flushed now; if that fails too,
        // every old build stays (#77).
        if self.fs.sync_file(&product_dir, RECEIPT_FILE).is_err() {
            return self.keep_all(&builds, &active).map_err(at(&builds_path));
        }
        self.collect_in(&builds, &active, running)
            .map_err(at(&builds_path))
    }

    /// Every build but the active one, kept because the receipt isn't known
    /// to be on disk.
    fn keep_all(&self, builds: &F::Dir, active: &BuildId) -> Result<Collected, FsError> {
        let mut entries = self.fs.list(builds)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Collected {
            removed: Vec::new(),
            kept: entries
                .into_iter()
                .filter(|e| !e.name.eq_ignore_ascii_case(active.as_str()))
                .map(|e| (e.name, KeptBecause::DurabilityUncertain))
                .collect(),
        })
    }

    /// Pin a real directory for the entire operation. A stray file or
    /// junction is unlinked without ever recursing into a replacement.
    fn open_for_removal(&self, builds: &F::Dir, name: &str) -> Result<Option<F::Dir>, FsError> {
        match self.fs.open_dir_for_removal(builds, name) {
            Ok(dir) => Ok(Some(dir)),
            Err(FsError::NotFound) => Ok(None),
            Err(FsError::Unsafe) => {
                self.fs.remove_leaf(builds, name)?;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// On NTFS the rename fails if a descendant is open, even with
    /// FILE_SHARE_DELETE. Once it succeeds no new open via the build ID
    /// can reach this tree. Probe both sides for mappings and hard links.
    fn remove_build(&self, builds: &F::Dir, name: &str, dir: F::Dir) -> Result<(), FsError> {
        require_idle(&self.fs, &dir)?;
        if name.starts_with(TRASH) {
            // A crash or failed deletion left this tree already detached.
            return self.fs.remove_open_dir(dir, builds, name);
        }
        let trash = format!("{TRASH}{name}");
        if let Err(e) = self.fs.rename_open_dir(&dir, builds, name, builds, &trash) {
            // NTFS can report access denied for an open descendant. Only
            // classify it as in use if the probe confirms it.
            require_idle(&self.fs, &dir)?;
            return Err(e);
        }
        if let Err(e) = require_idle(&self.fs, &dir) {
            // No deletion has started. Restore the name if possible, never
            // replacing another entry. Otherwise retry as trash next time.
            self.fs
                .rename_open_dir(&dir, builds, &trash, builds, name)?;
            return Err(e);
        }
        self.fs.remove_open_dir(dir, builds, &trash)
    }

    fn collect_in(
        &self,
        builds: &F::Dir,
        active: &BuildId,
        running: &[BuildId],
    ) -> Result<Collected, FsError> {
        let mut entries = self.fs.list(builds)?;
        // Reclaim an abandoned destination before retiring the same ID again.
        entries.sort_by_key(|e| !e.name.starts_with(TRASH));
        let mut collected = Collected::default();
        // Windows compares names without case, so do the same everywhere.
        let same = |name: &str, build: &BuildId| name.eq_ignore_ascii_case(build.as_str());
        for entry in entries {
            let name = entry.name;
            if same(&name, active) {
                continue;
            }
            if running.iter().any(|b| same(&name, b)) {
                collected.kept.push((name, KeptBecause::Running));
                continue;
            }
            let result = match self.open_for_removal(builds, &name) {
                Ok(Some(dir)) => self.remove_build(builds, &name, dir),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => collected.removed.push(name),
                Err(FsError::InUse) => collected.kept.push((name, KeptBecause::InUse)),
                Err(e) => collected
                    .kept
                    .push((name, KeptBecause::Failed(e.to_string()))),
            }
        }
        collected.removed.sort();
        collected.kept.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(collected)
    }

    // ---- The Hub index ----

    /// The Hub index, rebuilt from the receipts in the known Libraries (and
    /// any it listed) if it is missing, a link or unparseable; a read error is returned.
    pub fn index(&self) -> Result<LoadedIndex, InstallError> {
        let _lock = self.lock_index()?;
        match self.read_index()? {
            Some(mut index) => {
                // A failed write is tried again at the next read; what is
                // returned is right either way.
                if self.reconcile(&mut index) {
                    let _ = self.write_index(&index);
                }
                Ok(LoadedIndex {
                    index,
                    rebuilt: false,
                    skipped: Vec::new(),
                })
            }
            None => self.rebuild_locked(None),
        }
    }

    /// Brings the index up to date with the receipts, where a receipt is
    /// readable and describes the folder it was found in: an index update
    /// that failed after a commit leaves the index behind (#77). Each indexed
    /// product is checked in its own Library, and a product missing from the
    /// index (a first install whose index write failed) is added from the
    /// known Libraries. Returns whether anything changed.
    fn reconcile(&self, index: &mut HubIndex) -> bool {
        let mut changed = false;
        let mut libraries = self.libraries.clone();
        for l in index.libraries() {
            let l = PathBuf::from(l);
            if !libraries.contains(&l) {
                libraries.push(l);
            }
        }
        let mut found = HubIndex::default();
        let mut skipped = Vec::new();
        for library in libraries.iter().take(MAX_INDEX_ENTRIES) {
            self.scan_library(library, &mut found, &mut skipped);
        }
        for product in found.products() {
            // Never past the reader's limits: what is returned could be written.
            let room = index.products().len() < MAX_INDEX_ENTRIES
                && (index.libraries().contains(&product.library)
                    || index.libraries().len() < MAX_INDEX_ENTRIES);
            if room && index.product(&product.product).is_none() {
                index.set_product(product.clone());
                changed = true;
            }
        }
        for entry in index.products().to_vec() {
            let library = Path::new(&entry.library);
            let Some((library, receipt)) = self.receipt_in_place(library, &entry.product) else {
                continue;
            };
            let current = IndexedProduct {
                product: entry.product.clone(),
                library,
                build: receipt.build().clone(),
                volume: receipt.volume().to_owned(),
            };
            if current != entry {
                index.set_product(current);
                changed = true;
            }
        }
        changed
    }

    /// The product's valid receipt in `library`, with the Library's canonical
    /// path, if the receipt names the folder and volume it is in.
    fn receipt_in_place(&self, library: &Path, product: &ProductId) -> Option<(String, Receipt)> {
        let lib = self.fs.open_path(library).ok()?;
        let canonical = self.fs.path_of(&lib).ok()?;
        let dir = self.fs.open_dir(&lib, product.as_str()).ok()?;
        let path = canonical.join(product.as_str());
        let ReceiptState::Valid(receipt) = self.read_receipt(&dir, &path, product).ok()? else {
            return None;
        };
        let here = self.fs.volume_id(&dir).ok()?;
        if here != receipt.volume() || Some(receipt.path()) != path.to_str() {
            return None;
        }
        Some((text_path(&canonical).ok()?, receipt))
    }

    /// Rebuilds the index from the receipts, whatever it holds now.
    pub fn rebuild_index(&self) -> Result<LoadedIndex, InstallError> {
        let _lock = self.lock_index()?;
        let old = self.read_index()?;
        self.rebuild_locked(old.as_ref())
    }

    /// Removes `product` from the Hub index under the index lock (#22).
    pub fn remove_product_from_index(&self, product: &ProductId) -> Result<(), InstallError> {
        self.update_index(|index| {
            index.remove_product(product);
        })
    }

    /// Reads the current `index.json` without rebuilding or rewriting it.
    pub(crate) fn read_index_only(&self) -> Result<Option<HubIndex>, InstallError> {
        let _lock = self.lock_index()?;
        self.read_index()
    }

    /// Removes plain regular files inside `state\index\` and `state\locks\`,
    /// leaving both folders empty (ADR 0004, `--remove-products` once every
    /// managed product is gone). Any subfolder, link, reparse point or file
    /// that can't be removed (for example a lock held by another running hub)
    /// is left alone and returned.
    pub fn clear_state_files(&self) -> Result<Vec<(PathBuf, String)>, InstallError> {
        let mut left = Vec::new();
        for sub in [INDEX_DIR, LOCKS] {
            let dir_path = self.state.join(sub);
            let dir = match self.state_dir(sub) {
                Ok(d) => d,
                Err(e) => {
                    left.push((dir_path, e.to_string()));
                    continue;
                }
            };
            let entries = match self.fs.list_strict(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    left.push((dir_path, e.to_string()));
                    continue;
                }
            };
            for entry in entries {
                let path = dir_path.join(&entry.name);
                if entry.kind != EntryKind::File {
                    left.push((path, "not a regular file".into()));
                    continue;
                }
                if let Err(e) = self.fs.remove_file(&dir, &entry.name) {
                    left.push((path, e.to_string()));
                }
            }
        }
        Ok(left)
    }

    /// Adds a Library the player chose (Settings, #36) to the Hub index, by
    /// the canonical path of the folder it opens from the volume root, and
    /// returns that path. A link on the way is refused, never followed. The
    /// folder must exist.
    pub fn add_library(&self, library: &Path) -> Result<String, InstallError> {
        let dir = self.fs.open_path(library).map_err(at(library))?;
        let canonical = self
            .fs
            .path_of(&dir)
            .map_err(at(library))
            .and_then(|p| text_path(&p))?;
        self.update_index(|index| index.add_library(&canonical))?;
        Ok(canonical)
    }

    fn open_build(
        &self,
        lib: &F::Dir,
        product: &ProductId,
        build: &BuildId,
    ) -> Result<F::Dir, FsError> {
        let product_dir = self.fs.open_dir(lib, product.as_str())?;
        let builds = self.fs.open_dir(&product_dir, BUILDS)?;
        self.fs.open_dir(&builds, build.as_str())
    }

    /// The bytes in `product`'s build `build` in `library`, counted through
    /// the `Fs` seam: a link or reparse point in the tree is skipped, never
    /// followed. At most [`MAX_SIZE_ENTRIES`] entries are counted, so a
    /// planted tree can't keep the walk going; past that it is a lower bound.
    pub fn build_size(
        &self,
        library: &Path,
        product: &ProductId,
        build: &BuildId,
    ) -> Result<u64, InstallError> {
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let root = self.open_build(&lib, product, build).map_err(at(library))?;
        let mut total = 0u64;
        let mut seen = 0usize;
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in self.fs.list(&dir).map_err(at(library))? {
                seen += 1;
                if seen > MAX_SIZE_ENTRIES {
                    return Ok(total);
                }
                match entry.kind {
                    EntryKind::File => {
                        if let Ok((_, meta)) = self.fs.open_read(&dir, &entry.name) {
                            total = total.saturating_add(meta.len);
                        }
                    }
                    EntryKind::Dir => {
                        if let Ok(child) = self.fs.open_dir(&dir, &entry.name) {
                            stack.push(child);
                        }
                    }
                    EntryKind::Other => {}
                }
            }
        }
        Ok(total)
    }

    /// Whether `product`'s build `build` in `library` is currently in use:
    /// either listed in `running` (this hub's
    /// [`RunningBuilds`](crate::launch::RunningBuilds)) or, on Windows, having
    /// any file or subfolder open or mapped by any process across users and
    /// hub restarts (#69).
    ///
    /// Returns `Ok(false)` if the product, its `builds\` folder or the build
    /// folder does not exist. On Unix (development platforms) the OS probe
    /// walks the tree without following symlinks and returns `Ok(false)`, so
    /// in-use detection rests on `running`.
    pub fn build_in_use(
        &self,
        library: &Path,
        product: &ProductId,
        build: &BuildId,
        running: &[BuildId],
    ) -> Result<bool, InstallError> {
        if running
            .iter()
            .any(|b| b.as_str().eq_ignore_ascii_case(build.as_str()))
        {
            return Ok(true);
        }
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let build_path = library
            .join(product.as_str())
            .join(BUILDS)
            .join(build.as_str());
        let build_dir = match self.open_build(&lib, product, build) {
            Ok(dir) => dir,
            Err(FsError::NotFound) => return Ok(false),
            Err(FsError::InUse) => return Ok(true),
            Err(e) => return Err(at(&build_path)(e)),
        };
        build_in_use(&self.fs, &build_dir).map_err(at(&build_path))
    }

    fn update_index(&self, change: impl FnOnce(&mut HubIndex)) -> Result<(), InstallError> {
        let _lock = self.lock_index()?;
        let mut index = match self.read_index()? {
            Some(index) => index,
            None => self.rebuild_locked(None)?.index,
        };
        change(&mut index);
        self.write_index(&index)
    }

    /// The index, or `None` if it is missing, a link, too large or unparseable. A read error is an error.
    fn read_index(&self) -> Result<Option<HubIndex>, InstallError> {
        let dir = self.state_dir(INDEX_DIR)?;
        let bytes = match self.fs.open_read(&dir, INDEX_FILE) {
            // A read error isn't a lost index: rebuilding would drop the
            // Libraries only it knew.
            Ok((file, _)) => Some(
                read_limited(file, index::MAX_INDEX_LEN)
                    .map_err(io_at(&self.state.join(INDEX_DIR).join(INDEX_FILE)))?,
            ),
            Err(FsError::NotFound | FsError::Unsafe) => None,
            Err(e) => return Err(at(&self.state.join(INDEX_DIR).join(INDEX_FILE))(e)),
        };
        Ok(bytes.and_then(|b| HubIndex::parse(&b).ok()))
    }

    fn write_index(&self, index: &HubIndex) -> Result<(), InstallError> {
        let dir = self.state_dir(INDEX_DIR)?;
        let path = self.state.join(INDEX_DIR);
        // Never write an index the reader would refuse (#77): it would be
        // taken as lost and rebuilt, losing the Libraries only it knew.
        let bytes = index.to_bytes();
        if bytes.len() > index::MAX_INDEX_LEN || HubIndex::parse(&bytes).is_err() {
            return Err(InstallError::Io {
                path: path.join(INDEX_FILE),
                message: "the Hub index would be too large or unreadable, so it wasn't written"
                    .into(),
            });
        }
        self.remove_temporaries(&dir, INDEX_FILE);
        // The index can be rebuilt from the receipts, and a stale entry is
        // put right at the next read, so a flush that failed doesn't matter.
        self.replace_file(&dir, &path, INDEX_FILE, &bytes)
            .map(|_| ())
    }

    fn rebuild_locked(&self, old: Option<&HubIndex>) -> Result<LoadedIndex, InstallError> {
        let mut libraries: Vec<PathBuf> = self.libraries.clone();
        for l in old.map(HubIndex::libraries).unwrap_or_default() {
            let l = PathBuf::from(l);
            if !libraries.contains(&l) {
                libraries.push(l);
            }
        }
        let mut index = HubIndex::default();
        let mut skipped = Vec::new();
        for library in libraries.iter().take(MAX_INDEX_ENTRIES) {
            self.scan_library(library, &mut index, &mut skipped);
        }
        self.write_index(&index)?;
        Ok(LoadedIndex {
            index,
            rebuilt: true,
            skipped,
        })
    }

    /// Adds a Library and the products whose receipts describe their folder.
    fn scan_library(&self, library: &Path, index: &mut HubIndex, skipped: &mut Vec<Skipped>) {
        let given = library.to_string_lossy().into_owned();
        let opened = self.fs.open_path(library).and_then(|dir| {
            let canonical = self.fs.path_of(&dir)?;
            let entries = self.fs.list(&dir)?;
            Ok((dir, canonical, entries))
        });
        let (lib, canonical, mut entries) = match opened {
            Ok(found) => found,
            Err(e) => {
                // A missing drive: still a known Library.
                if !given.is_empty() && !given.chars().any(char::is_control) {
                    index.add_library(&given);
                }
                skipped.push(Skipped {
                    library: given,
                    name: String::new(),
                    reason: SkipReason::LibraryUnavailable(e.to_string()),
                });
                return;
            }
        };
        let Ok(library_text) = text_path(&canonical) else {
            return;
        };
        // The same Library under two spellings (as given, and as the old
        // index had it) is scanned once.
        if index.libraries().contains(&library_text) {
            return;
        }
        index.add_library(&library_text);
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            let skip = |reason| Skipped {
                library: library_text.clone(),
                name: entry.name.clone(),
                reason,
            };
            if index.products().len() >= MAX_INDEX_ENTRIES {
                break;
            }
            match entry.kind {
                EntryKind::File => continue,
                EntryKind::Other => {
                    skipped.push(skip(SkipReason::Unsafe));
                    continue;
                }
                EntryKind::Dir => {}
            }
            let Ok(product) = ProductId::parse(&entry.name) else {
                skipped.push(skip(SkipReason::NotAProduct));
                continue;
            };
            let path = canonical.join(&entry.name);
            let dir = match self.fs.open_dir(&lib, &entry.name) {
                Ok(dir) => dir,
                Err(FsError::Unsafe) => {
                    skipped.push(skip(SkipReason::Unsafe));
                    continue;
                }
                Err(e) => {
                    skipped.push(skip(SkipReason::BadReceipt(e.to_string())));
                    continue;
                }
            };
            let receipt = match self.read_receipt(&dir, &path, &product) {
                Ok(ReceiptState::Valid(r)) => r,
                Ok(ReceiptState::Missing) => {
                    skipped.push(skip(SkipReason::NoReceipt));
                    continue;
                }
                Ok(ReceiptState::Bad(m)) => {
                    skipped.push(skip(SkipReason::BadReceipt(m)));
                    continue;
                }
                Ok(ReceiptState::Wrong(_)) => {
                    skipped.push(skip(SkipReason::WrongProduct));
                    continue;
                }
                Err(InstallError::Unsafe { .. }) => {
                    skipped.push(skip(SkipReason::Unsafe));
                    continue;
                }
                Err(e) => {
                    skipped.push(skip(SkipReason::BadReceipt(e.to_string())));
                    continue;
                }
            };
            let here = self.fs.volume_id(&dir).ok();
            if here.as_deref() != Some(receipt.volume()) || Some(receipt.path()) != path.to_str() {
                skipped.push(skip(SkipReason::Moved));
                continue;
            }
            if index.product(&product).is_some() {
                skipped.push(skip(SkipReason::Duplicate));
                continue;
            }
            index.set_product(IndexedProduct {
                product,
                library: library_text.clone(),
                build: receipt.build().clone(),
                volume: receipt.volume().to_owned(),
            });
        }
    }
}

struct Fill<'a, F: Fs> {
    target: &'a F::Dir,
    target_path: &'a Path,
    product_dir: &'a F::Dir,
    builds: &'a F::Dir,
    previous: Option<&'a BuildId>,
    digest: Blake3Digest,
    staged: &'a StagedBuild,
    evidence: &'a Evidence,
}

/// Where a file may come from, besides a copy.
struct Sources<'a, D> {
    previous: Option<&'a D>,
    staging: Option<&'a D>,
}

/// A flushed new file under a temporary name, still open.
struct PendingFile {
    file: File,
    temp: String,
}

#[derive(Default)]
struct Counts {
    linked_from_previous: usize,
    from_staging: usize,
    copied: usize,
}

enum Placed {
    LinkedFromPrevious,
    FromStaging,
    Copied,
}

/// Open folders of one tree, by their path below its root (which the caller
/// holds). `None` where a folder is missing or unsafe.
struct Tree<'a, D> {
    root: Option<&'a D>,
    dirs: HashMap<String, Option<D>>,
}

impl<'a, D> Tree<'a, D> {
    fn new(root: Option<&'a D>) -> Self {
        Self {
            root,
            dirs: HashMap::new(),
        }
    }

    fn get(&self, key: &str) -> Option<&D> {
        if key.is_empty() {
            self.root
        } else {
            self.dirs.get(key).and_then(Option::as_ref)
        }
    }

    fn all(&self) -> impl Iterator<Item = &D> {
        self.root.into_iter().chain(self.dirs.values().flatten())
    }

    /// The folder at `segments`, opening each level once.
    fn open<F: Fs<Dir = D>>(&mut self, fs: &F, segments: &[&str]) -> Option<&D> {
        let mut key = String::new();
        for segment in segments {
            let child = if key.is_empty() {
                (*segment).to_owned()
            } else {
                format!("{key}/{segment}")
            };
            if !self.dirs.contains_key(&child) {
                let opened = self
                    .get(&key)
                    .and_then(|parent| fs.open_dir(parent, segment).ok());
                self.dirs.insert(child.clone(), opened);
            }
            key = child;
        }
        self.get(&key)
    }

    /// The folder at `segments`, creating each missing level.
    fn ensure<F: Fs<Dir = D>>(
        &mut self,
        fs: &F,
        segments: &[&str],
        path: &Path,
    ) -> Result<&D, InstallError> {
        let mut key = String::new();
        for segment in segments {
            let child = if key.is_empty() {
                (*segment).to_owned()
            } else {
                format!("{key}/{segment}")
            };
            if !self.dirs.contains_key(&child) {
                let parent = self.get(&key).expect("created above");
                let made = fs.create_dir(parent, segment).map_err(at(path))?;
                self.dirs.insert(child.clone(), Some(made));
            }
            key = child;
        }
        Ok(self.get(&key).expect("created above"))
    }
}

struct Trees<'a, D> {
    target: Tree<'a, D>,
    previous: Tree<'a, D>,
    staging: Tree<'a, D>,
}

/// Whether a file's length and (on Unix) mode are the descriptor entry's.
pub(crate) fn fits(meta: &FileMeta, entry: &FileEntry) -> bool {
    let want = if entry.executable() { 0o755 } else { 0o644 };
    meta.len == entry.length() && meta.mode.is_none_or(|m| m == want)
}

/// The BLAKE3 digest of exactly `length` bytes, or `None` if the file is
/// shorter or longer.
fn hash_exact(file: File, length: u64) -> std::io::Result<Option<Blake3Digest>> {
    let mut hasher = blake3::Hasher::new();
    let read = std::io::copy(&mut file.take(length.saturating_add(1)), &mut hasher)?;
    Ok((read == length).then(|| Blake3Digest::from(*hasher.finalize().as_bytes())))
}

pub(crate) fn read_limited(file: File, max: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The bytes the evidence takes, plus room for the receipt.
fn evidence_len(evidence: &Evidence, staged: &StagedBuild) -> u64 {
    let signed = |s: &crate::trust::Signed| (s.bytes.len() + s.signature.len()) as u64;
    evidence.roots.iter().map(signed).sum::<u64>()
        + signed(&evidence.key_auth)
        + signed(&evidence.record)
        + staged.descriptor_bytes().len() as u64
        + MAX_RECEIPT_LEN as u64
}

/// The release `Trust` accepted must be the one staged, and its evidence
/// exactly what was checked (#77).
fn check_evidence(staged: &StagedBuild, accepted: &AcceptedRelease) -> Result<(), InstallError> {
    let evidence = accepted.evidence();
    let record =
        ReleaseRecord::parse(&evidence.record.bytes).map_err(|_| InstallError::EvidenceMismatch)?;
    let descriptor = staged.descriptor_bytes();
    let reference = record.descriptor();
    let ok = &record == staged.record()
        && accepted.record() == staged.record()
        && descriptor.len() as u64 == reference.size()
        && Blake3Digest::from(*blake3::hash(descriptor).as_bytes()) == reference.blake3()
        && !evidence.roots.is_empty()
        && evidence.roots.len() <= MAX_ROOTS;
    if ok {
        Ok(())
    } else {
        Err(InstallError::EvidenceMismatch)
    }
}

/// Probes an open build folder `build_dir` for any file or subfolder currently
/// open or mapped by any process, across users and hub restarts (#69).
///
/// `build_dir` must be the only open handle this process holds to that folder:
/// on Windows, `FileProcessIdsUsingFileInformation` excludes the handle passed
/// to it, so any other handle (including a mapped executable or DLL, a
/// memory-mapped data file, a file opened with `FILE_SHARE_DELETE`, or a
/// folder held as another process's working directory) reports the build as in
/// use. Links and reparse points inside the tree are skipped without being
/// followed.
///
/// On Unix (development platforms) there is no unprivileged cross-user
/// open-file query and unlinking an open file does not disturb its readers, so
/// this walks the tree without following symlinks and returns `Ok(false)`.
pub fn build_in_use<F: Fs>(fs: &F, build_dir: &F::Dir) -> Result<bool, FsError> {
    match require_idle(fs, build_dir) {
        Ok(()) => Ok(false),
        Err(FsError::InUse) => Ok(true),
        Err(e) => Err(e),
    }
}

/// A positive query and an incompatible sharing mode both stop the walk.
fn require_idle<F: Fs>(fs: &F, build_dir: &F::Dir) -> Result<(), FsError> {
    if fs.dir_in_use(build_dir)? {
        return Err(FsError::InUse);
    }
    let mut seen = 0usize;
    let mut stack = vec![fs.list_strict(build_dir)?.into_iter()];
    let mut open_dirs: Vec<F::Dir> = Vec::new();
    while let Some(next) = stack.last_mut().map(Iterator::next) {
        let Some(entry) = next else {
            stack.pop();
            open_dirs.pop();
            continue;
        };
        seen += 1;
        if seen > MAX_SIZE_ENTRIES {
            return Err(FsError::Io(std::io::Error::other(
                "too many entries in the build folder to check whether it is in use",
            )));
        }
        let dir = open_dirs.last().unwrap_or(build_dir);
        match entry.kind {
            EntryKind::File => match fs.file_in_use(dir, &entry.name) {
                Ok(true) => return Err(FsError::InUse),
                Ok(false) | Err(FsError::NotFound) => {}
                Err(e) => return Err(e),
            },
            EntryKind::Dir => {
                let child = match fs.open_dir(dir, &entry.name) {
                    Err(FsError::NotFound) => continue,
                    other => other?,
                };
                if fs.dir_in_use(&child)? {
                    return Err(FsError::InUse);
                }
                stack.push(fs.list_strict(&child)?.into_iter());
                open_dirs.push(child);
            }
            EntryKind::Other => {}
        }
    }
    Ok(())
}

/// A path as stored in a receipt or the index: valid Unicode only.
fn text_path(path: &Path) -> Result<String, InstallError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| InstallError::Unsafe {
            path: path.to_owned(),
        })
}
