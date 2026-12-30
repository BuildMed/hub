//! Launching an installed product (#13; ADR 0002, "Build
//! descriptor" and "Checks before writing anything"; ADR 0004, "Elevation
//! check", "Safe path handling" and "What protects products in a writable
//! Library"; ADR 0005).
//!
//! [`Launcher::launch`] starts the active build's entry point. Nothing on
//! this path touches the network: it reads the receipt, the build's `.hub\`
//! evidence and local trust state only. A product that has the launch check
//! ([`pass`]) then waits for [`Launched::answer`], which does; any other
//! always launches offline (`docs/decisions.md`). In order, it:
//!
//! 1. refuses if this process is elevated (ADR 0004's table, [`crate::elevation`]);
//! 2. takes the product's lock, so no activation or collection runs while
//!    the build is checked, and reads the (untrusted) receipt;
//! 3. opens `builds\<id>\` through the [`Fs`] seam, refusing any link or
//!    reparse point, and reads its `.hub\` evidence: exactly the files ADR
//!    0004 allows, roots `1..n` with no gap, each within its size limit;
//! 4. authorises it with [`Trust::authorise_launch`] (offline: expiry and
//!    the floor don't count; a revoked epoch does), and checks the signed
//!    record names this product, this build, the receipt's descriptor and
//!    this platform;
//! 5. lists the build tree and refuses any entry the descriptor doesn't name
//!    and any file it names that is missing (ADR 0004, "Refuse extra files");
//! 6. opens the working directory and the entry executable folder by folder
//!    from the build's handle, and **pins** the executable
//!    ([`Fs::open_pinned`]) while it is hashed against the descriptor and
//!    until the process has started;
//! 7. checks every other file the descriptor lists (#35, [`integrity`]): its
//!    length and Unix mode, and its BLAKE3 unless it is `size-only`, in
//!    parallel, each pinned on Windows until the process has started (folder
//!    pins stay held in [`Launched`] until the product exits); then lists the
//!    tree and `.hub\` again, so a file planted while the build was hashed is
//!    refused too. A mismatch is an error whose [`LaunchError::needs_repair`]
//!    is true: the hub offers Repair;
//! 8. starts the process with the descriptor's arguments, its working
//!    directory (the build root when it names none) and a `PATH` with no
//!    relative entries and no Library folders in it, and records the build as
//!    running before the lock is released.
//!
//! **Running builds:** [`RunningBuilds`] holds every build this hub has
//! started that is still running, counting the processes the product starts
//! itself (a Windows job object; a Unix process group). Pass
//! [`RunningBuilds::builds`] to [`Machine::activate`] and
//! [`Machine::collect_old_builds`]; when a product exits,
//! [`Launcher::collect_after_exit`] collects the builds it no longer holds.

mod cmdline;
mod integrity;
pub mod pass;
mod portal;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use portal::Portal;

pub use cmdline::{CommandLineError, MAX_COMMAND_LINE, command_line};

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use thiserror::Error;

use crate::descriptor::{BuildDescriptor, FileEntry, HUB_FOLDER, MAX_DESCRIPTOR_LEN};
use crate::digest::Blake3Digest;
use crate::download::{Cancel, Track};
use crate::elevation::{self, Elevation};
use crate::id::{BuildId, ProductId};
use crate::install::fs::{EntryKind, Fs, FsError};
use crate::install::{Collected, InstallError, Machine, ProductLock, read_limited};
use crate::record::{Arch, MAX_RECORD_LEN, Os, ReleaseRecord};
use crate::trust::documents::MAX_TRUST_DOC_LEN;
use crate::trust::sig::MAX_SIGNATURE_FILE_LEN;
use crate::trust::state::MAX_ROOTS;
use crate::trust::{Evidence, Signed, Trust, TrustError, TrustStore};

use pass::{Answered, CHECKED_PRODUCTS, Limits, PassIssuer, Pipes};

const BUILDS: &str = "builds";
pub(crate) const ROOTS: &str = "roots";
/// The files ADR 0004 allows directly in `.hub\`, besides `roots\`, with the
/// most each may hold.
pub(crate) const EVIDENCE_FILES: [(&str, usize); 5] = [
    ("release.json", MAX_RECORD_LEN),
    ("release.sig", MAX_SIGNATURE_FILE_LEN),
    ("descriptor.json", MAX_DESCRIPTOR_LEN),
    ("key-auth.json", MAX_TRUST_DOC_LEN),
    ("key-auth.sig", MAX_SIGNATURE_FILE_LEN),
];

/// Why a product wasn't launched.
#[derive(Debug, Error)]
pub enum LaunchError {
    /// ADR 0004: an elevated hub launches nothing.
    #[error(
        "BuildMed Hub is running as administrator, so it won't launch products; restart it without \"Run as administrator\""
    )]
    Elevated,
    /// The elevation check itself failed: treated as elevated (fail closed).
    #[error(
        "couldn't check whether BuildMed Hub is running as administrator ({0}), so nothing is launched"
    )]
    ElevationUnknown(String),
    /// Another operation on this product (an update, a repair) holds its lock.
    #[error("another operation on this product is running")]
    Busy,
    #[error("the product isn't installed in this Library")]
    NotInstalled,
    /// Reading the receipt, taking the lock or reaching the Library failed.
    #[error(transparent)]
    Install(InstallError),
    /// The Library folder doesn't exist or its drive isn't connected:
    /// nothing in the build is at fault, so Repair wouldn't help.
    #[error("the Library at {path:?} isn't available; check that the drive is connected")]
    LibraryMissing { path: PathBuf },
    /// Another program (for example antivirus or backup software) holds a
    /// build file or folder in a way that conflicts with pinning it for
    /// launch; trying again once it finishes should work.
    #[error("another program is using {path:?}; try again in a moment")]
    InUse { path: PathBuf },
    /// The Library, the product's folder, its receipt or `state\` is a link,
    /// reparse point or unexpected entry, or the Library or product folder
    /// can't be opened: nothing in the build is at fault, so Repair wouldn't
    /// help. (A Library whose folder or drive is missing is
    /// [`LaunchError::LibraryMissing`], also not repairable.)
    #[error("{path:?} can't be reached safely ({message})")]
    Unreachable { path: PathBuf, message: String },
    /// A link, reparse point or unexpected kind of entry in the build or on
    /// the way to it.
    #[error("{path:?} is a link, a reparse point or an unexpected entry, so the launch is refused")]
    Unsafe { path: PathBuf },
    /// The `.hub\` evidence is missing, too large, or holds something else.
    #[error("{path:?}: {reason}; Repair the product")]
    Evidence { path: PathBuf, reason: String },
    /// The signed evidence doesn't authorise this launch.
    #[error("the build's signed evidence doesn't allow it to launch: {0}")]
    Trust(TrustError),
    /// The signed record is for another product or build than the receipt
    /// names, or another descriptor.
    #[error("the build's signed record doesn't match the receipt ({0}); Repair the product")]
    WrongBuild(&'static str),
    /// The receipt names another folder or volume: the product was copied
    /// or moved. Reinstall or Repair it where it is.
    #[error("the product was copied or moved here; Repair it")]
    Moved,
    #[error("this build is for {os:?} on {arch:?}, so it can't run here")]
    WrongPlatform { os: Os, arch: Arch },
    /// A file or folder in the build that the descriptor doesn't list.
    #[error("{path:?} isn't part of the build; Repair the product")]
    ExtraFile { path: PathBuf },
    #[error("{path:?} is missing from the build; Repair the product")]
    MissingFile { path: PathBuf },
    /// A file whose length, mode or hash isn't the descriptor's.
    #[error("{path:?} has been changed; Repair the product")]
    Tampered { path: PathBuf },
    /// On Windows, the entry point must be an `.exe`: `CreateProcessW` would
    /// run a `.bat` or `.cmd` through `cmd.exe`, which parses its arguments
    /// by other rules.
    #[error("the entry point {0:?} isn't an .exe")]
    NotAnExe(String),
    /// A path `CreateProcessW` can't take as it is.
    #[error("{path:?} is too long to start a program from")]
    PathTooLong { path: PathBuf },
    #[error("the command line can't be made: {0}")]
    CommandLine(CommandLineError),
    #[error("{path:?}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("the product couldn't be started: {0}")]
    Spawn(String),
    /// The player cancelled before the product was started.
    #[error("the start was cancelled")]
    Cancelled,
}

impl LaunchError {
    /// Whether the build itself is damaged or isn't what was signed, so the
    /// hub offers Repair (#21) instead of Play (ADR 0004, "Before every
    /// launch", step 4). Nothing was launched. True for a changed, missing
    /// or extra file, a link inside the build, damaged `.hub\` evidence or
    /// evidence the trust rules refuse (a revoked epoch included: repairing
    /// installs the channel's current release), a damaged receipt or one
    /// that doesn't match the build, and a product copied or moved here.
    /// False when the build isn't at fault: an elevated hub, another
    /// operation holding the product, the hub's own trust state or `state\`
    /// failing, an unreachable Library, a build for another platform, or a
    /// failure to read or start.
    pub fn needs_repair(&self) -> bool {
        match self {
            Self::Unsafe { .. }
            | Self::Evidence { .. }
            | Self::WrongBuild(_)
            | Self::Moved
            | Self::ExtraFile { .. }
            | Self::MissingFile { .. }
            | Self::Tampered { .. } => true,
            Self::Trust(e) => trust_needs_repair(e),
            Self::Install(e) => matches!(e, InstallError::BadReceipt { .. }),
            Self::Elevated
            | Self::ElevationUnknown(_)
            | Self::Busy
            | Self::NotInstalled
            | Self::LibraryMissing { .. }
            | Self::InUse { .. }
            | Self::Unreachable { .. }
            | Self::WrongPlatform { .. }
            | Self::NotAnExe(_)
            | Self::PathTooLong { .. }
            | Self::CommandLine(_)
            | Self::Io { .. }
            | Self::Spawn(_)
            | Self::Cancelled => false,
        }
    }
}

/// Whether a trust refusal is the build's evidence's fault. The hub's own
/// state (the embedded roots, the machine anchor, the user's checkpoint)
/// failing isn't something repairing a product fixes.
fn trust_needs_repair(e: &TrustError) -> bool {
    use crate::trust::Source;
    match e {
        TrustError::Document { from, .. }
        | TrustError::RootNotInHistory { from, .. }
        | TrustError::RootSignature { from, .. }
        | TrustError::RootTransition { from, .. }
        | TrustError::RootUnverified { from, .. } => *from == Source::Evidence,
        TrustError::Signature { .. }
        | TrustError::EvidenceRoots
        | TrustError::KeyNotAuthorised
        | TrustError::KeyMismatch
        | TrustError::OutOfScope
        | TrustError::StaleKeyAuthorisation
        | TrustError::EpochRetired
        | TrustError::EpochRevoked
        | TrustError::WrongTrack
        | TrustError::Expired(_)
        | TrustError::BelowFloor { .. }
        | TrustError::DescriptorMismatch => true,
        TrustError::Store { .. }
        | TrustError::FutureIssue(_)
        | TrustError::CheckpointLimit
        | TrustError::HubTooOld { .. }
        | TrustError::RootConflict { .. } => false,
    }
}

/// Maps an error reaching the Library or the product's folder (above the
/// build) to [`LaunchError::Unreachable`].
fn unreachable(path: &Path) -> impl Fn(FsError) -> LaunchError + '_ {
    move |e| LaunchError::Unreachable {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

/// Opens the Library root before reading the receipt so an already-missing
/// Library or unplugged drive reports [`LaunchError::LibraryMissing`] rather
/// than a generic install I/O error.
fn open_library<F: Fs>(fs: &F, library: &Path) -> Result<F::Dir, LaunchError> {
    fs.open_path(library).map_err(|e| match e {
        FsError::NotFound => LaunchError::LibraryMissing {
            path: library.to_owned(),
        },
        #[cfg(windows)]
        FsError::Io(ref io_err) if windows::is_missing_drive(io_err) => {
            LaunchError::LibraryMissing {
                path: library.to_owned(),
            }
        }
        other => LaunchError::Unreachable {
            path: library.to_owned(),
            message: other.to_string(),
        },
    })
}

fn at(path: &Path) -> impl Fn(FsError) -> LaunchError + '_ {
    move |e| match e {
        FsError::Unsafe => LaunchError::Unsafe {
            path: path.to_owned(),
        },
        FsError::NotFound => LaunchError::MissingFile {
            path: path.to_owned(),
        },
        FsError::InUse => LaunchError::InUse {
            path: path.to_owned(),
        },
        other => LaunchError::Io {
            path: path.to_owned(),
            message: other.to_string(),
        },
    }
}

fn io_at(path: &Path) -> impl Fn(io::Error) -> LaunchError + '_ {
    move |e| LaunchError::Io {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

impl From<InstallError> for LaunchError {
    fn from(e: InstallError) -> Self {
        match e {
            InstallError::Busy => Self::Busy,
            // A link at the Library, the product folder, `receipt.json` or
            // `state\`: above the build, so Repair wouldn't remove it.
            InstallError::Unsafe { path } => Self::Unreachable {
                path,
                message: "a link, reparse point or unexpected entry".into(),
            },
            other => Self::Install(other),
        }
    }
}

// ---- Starting processes ----

/// What to start: everything resolved and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The entry executable's absolute path, inside the build.
    pub program: PathBuf,
    /// The descriptor's arguments, exactly.
    pub arguments: Vec<String>,
    /// The working directory's absolute path, inside the build.
    pub working_directory: PathBuf,
    /// The `PATH` the product gets: the hub's, cleaned. `None` unsets it.
    pub path: Option<OsString>,
    /// Start it with pipes for the launch check ([`pass`]) as its standard
    /// input and output.
    pub check: bool,
}

/// How a product exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCode {
    /// The first process's exit code, or `None` if a signal ended it (Unix).
    pub code: Option<i32>,
}

/// A started product: its first process and every process it started.
pub trait Process: Send {
    /// Blocks until the first process and every process it started have
    /// exited, and returns the first process's exit code.
    fn wait(&mut self) -> io::Result<ExitCode>;
    /// Whether any of them is still running.
    fn is_running(&mut self) -> io::Result<bool>;
    /// Ends all of them now.
    fn stop(&mut self) -> io::Result<()>;
}

/// What a spawner started.
pub struct Started {
    pub process: Box<dyn Process>,
    /// The hub's ends, exactly when [`Plan::check`] asks for them.
    pub pipes: Option<Pipes>,
}

impl Started {
    /// A product without the launch check.
    pub fn unchecked(process: impl Process + 'static) -> Self {
        Self {
            process: Box::new(process),
            pipes: None,
        }
    }
}

/// Starts processes. [`OsSpawner`] is the real one; tests record plans.
pub trait Spawn: Send + Sync {
    fn spawn(&self, plan: &Plan) -> io::Result<Started>;
}

/// Held while a process that inherits handles is started. The product's ends
/// of its pipes can be inherited for that moment, and another process started
/// then could keep them open. So whatever else starts one in this process
/// takes this first.
pub fn starting_a_process() -> MutexGuard<'static, ()> {
    static STARTING: Mutex<()> = Mutex::new(());
    STARTING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The real process starter: on Windows `CreateProcessW`, suspended, put in
/// a job object of its own, then resumed, so every process the product
/// starts is counted; on Unix a new process group.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsSpawner;

#[cfg(windows)]
impl Spawn for OsSpawner {
    fn spawn(&self, plan: &Plan) -> io::Result<Started> {
        windows::spawn(plan)
    }
}

#[cfg(unix)]
impl Spawn for OsSpawner {
    fn spawn(&self, plan: &Plan) -> io::Result<Started> {
        unix::spawn(plan)
    }
}

// ---- Running builds ----

/// The builds this hub has started that are still running, shared between
/// launching and whatever activates or collects builds.
#[derive(Debug, Clone, Default)]
pub struct RunningBuilds(Arc<Mutex<Vec<(ProductId, BuildId)>>>);

impl RunningBuilds {
    /// The locked product's running builds, for [`Machine::activate`] and
    /// [`Machine::collect_old_builds`] under that same lock. Read under the
    /// lock, the list can't go stale before it is used: a launch counts its
    /// build as running before it releases the lock.
    pub fn builds(&self, lock: &ProductLock) -> Vec<BuildId> {
        self.builds_of(lock.product())
    }

    fn builds_of(&self, product: &ProductId) -> Vec<BuildId> {
        let mut builds: Vec<BuildId> = self
            .lock()
            .iter()
            .filter(|(p, _)| p == product)
            .map(|(_, b)| b.clone())
            .collect();
        builds.dedup();
        builds
    }

    pub fn is_running(&self, product: &ProductId) -> bool {
        self.lock().iter().any(|(p, _)| p == product)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(ProductId, BuildId)>> {
        // A panic while holding it can't leave the list half-changed.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, product: &ProductId, build: &BuildId) -> RunningGuard {
        self.lock().push((product.clone(), build.clone()));
        RunningGuard {
            set: self.clone(),
            product: product.clone(),
            build: build.clone(),
        }
    }
}

/// One entry in [`RunningBuilds`], removed when dropped.
#[derive(Debug)]
struct RunningGuard {
    set: RunningBuilds,
    product: ProductId,
    build: BuildId,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        let mut list = self.set.lock();
        if let Some(i) = list
            .iter()
            .position(|(p, b)| *p == self.product && *b == self.build)
        {
            list.remove(i);
        }
    }
}

/// State held while a launched product is running: its entry in
/// [`RunningBuilds`] and, on Windows, the type-erased pinned folder handles
/// for the build root and every descriptor subfolder so those folders
/// can't be renamed or swapped while the product runs. Dropped together
/// once the product's exit is confirmed.
struct ActiveRun {
    _running: RunningGuard,
    _folder_pins: Option<Box<dyn Send>>,
}

/// A product this hub started. Its build counts as running (and, on Windows,
/// its build folders stay pinned) until the product and every process it
/// started have exited, as [`Launched::wait`] confirms. Dropped without that,
/// a thread waits for the exit instead; if waiting fails, the build stays
/// counted as running for the rest of this hub's life, so it is never removed
/// while it may be in use.
pub struct Launched {
    product: ProductId,
    build: BuildId,
    library: PathBuf,
    process: Option<Box<dyn Process>>,
    active: Option<ActiveRun>,
    check: Option<Check>,
}

/// A started product's launch check, until it is answered. Dropping it closes
/// the pipes, which the product takes as a refusal.
struct Check {
    /// What the build's signed record says it is.
    track: Track,
    pipes: Pipes,
}

impl std::fmt::Debug for Launched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launched")
            .field("product", &self.product)
            .field("build", &self.build)
            .field("library", &self.library)
            .finish_non_exhaustive()
    }
}

impl Launched {
    pub fn product(&self) -> &ProductId {
        &self.product
    }

    pub fn build(&self) -> &BuildId {
        &self.build
    }

    /// Whether the product waits for [`Launched::answer`] before it starts.
    pub fn is_waiting(&self) -> bool {
        self.check.is_some()
    }

    /// Answers the product's launch check with a pass from `issuer`, or tells
    /// it there is none. Returns `None` if it isn't waiting for an answer.
    pub async fn answer(
        &mut self,
        issuer: &dyn PassIssuer,
        cancel: &Cancel,
        limits: &Limits,
    ) -> Option<Answered> {
        let check = self.check.take()?;
        let process = self.process.as_mut()?;
        Some(
            pass::answer(
                process.as_mut(),
                check.pipes,
                &check.track,
                issuer,
                cancel,
                limits,
            )
            .await,
        )
    }

    /// Ends the product and everything it started. [`Launched::wait`] still
    /// says when they are gone.
    pub fn stop(&mut self) -> io::Result<()> {
        match &mut self.process {
            Some(process) => process.stop(),
            None => Ok(()),
        }
    }

    pub fn is_running(&mut self) -> io::Result<bool> {
        match &mut self.process {
            Some(process) if self.active.is_some() => process.is_running(),
            _ => Ok(false),
        }
    }

    /// Blocks until the product and every process it started have exited,
    /// and only then stops counting its build as running and releases its
    /// folder pins. If waiting fails, the build is still counted, and `wait`
    /// may be called again.
    pub fn wait(&mut self) -> io::Result<Exited> {
        let process = self
            .process
            .as_mut()
            .ok_or_else(|| io::Error::other("the product was already waited for"))?;
        let exit = process.wait()?;
        self.process = None;
        self.active = None;
        Ok(Exited {
            product: self.product.clone(),
            build: self.build.clone(),
            library: self.library.clone(),
            exit,
        })
    }
}

impl Drop for Launched {
    fn drop(&mut self) {
        let (Some(mut process), Some(active)) = (self.process.take(), self.active.take()) else {
            return;
        };
        // The active state waits in a slot both sides can reach: if the thread
        // can't be started, its closure is dropped, but the state isn't in it.
        let slot = Arc::new(Mutex::new(Some(active)));
        let watched = Arc::clone(&slot);
        let take =
            |slot: &Mutex<Option<ActiveRun>>| slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        let started = std::thread::Builder::new()
            .name("buildmed-product-exit".into())
            .spawn(move || {
                let exited = process.wait().is_ok();
                let active = take(&watched);
                if exited {
                    drop(active);
                } else {
                    // Never confirmed gone: keep counting it and keep its pins.
                    std::mem::forget(active);
                }
            });
        if started.is_err() {
            // No thread to wait with: keep counting the build and keep its pins.
            std::mem::forget(take(&slot));
        }
    }
}

/// A product that has exited: pass it to [`Launcher::collect_after_exit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exited {
    pub product: ProductId,
    pub build: BuildId,
    pub library: PathBuf,
    pub exit: ExitCode,
}

// ---- Launching ----

/// Launches products and knows which builds are running.
pub struct Launcher<P: Spawn = OsSpawner> {
    spawner: P,
    elevation: fn() -> io::Result<Elevation>,
    running: RunningBuilds,
    also_checked: Vec<ProductId>,
}

impl Default for Launcher<OsSpawner> {
    fn default() -> Self {
        Self::new()
    }
}

impl Launcher<OsSpawner> {
    pub fn new() -> Self {
        Self::with_spawner(OsSpawner)
    }
}

impl<P: Spawn> Launcher<P> {
    pub fn with_spawner(spawner: P) -> Self {
        Self {
            spawner,
            elevation: elevation::elevation,
            running: RunningBuilds::default(),
            also_checked: Vec::new(),
        }
    }

    /// Gives more products the launch check than [`CHECKED_PRODUCTS`], for
    /// trying it out. There is no way to take it from one.
    pub fn with_checked(mut self, products: Vec<ProductId>) -> Self {
        self.also_checked = products;
        self
    }

    /// Whether `product` has the launch check.
    pub fn is_checked(&self, product: &ProductId) -> bool {
        CHECKED_PRODUCTS.contains(&product.as_str()) || self.also_checked.contains(product)
    }

    /// Replaces the token check, for tests.
    pub fn with_elevation(mut self, check: fn() -> io::Result<Elevation>) -> Self {
        self.elevation = check;
        self
    }

    /// The builds this launcher has started that are still running.
    pub fn running(&self) -> &RunningBuilds {
        &self.running
    }

    /// Launches `product`'s active build from `library`. One with the launch
    /// check then waits for [`Launched::answer`].
    pub fn launch<F: Fs, S: TrustStore>(
        &self,
        machine: &Machine<F>,
        trust: &Trust<S>,
        library: &Path,
        product: &ProductId,
    ) -> Result<Launched, LaunchError>
    where
        F::Dir: 'static,
    {
        self.launch_unless(&Cancel::default(), machine, trust, library, product)
    }

    /// [`Launcher::launch`], unless `cancel` is cancelled first: then nothing
    /// is started, however far the build has been checked.
    pub fn launch_unless<F: Fs, S: TrustStore>(
        &self,
        cancel: &Cancel,
        machine: &Machine<F>,
        trust: &Trust<S>,
        library: &Path,
        product: &ProductId,
    ) -> Result<Launched, LaunchError>
    where
        // The background waiter can outlive the machine that opened the folders.
        F::Dir: 'static,
    {
        match (self.elevation)() {
            Ok(e) if e.may_launch() => {}
            Ok(_) => return Err(LaunchError::Elevated),
            Err(e) => return Err(LaunchError::ElevationUnknown(e.to_string())),
        }
        let lock = machine.lock(product)?;
        let fs = machine.fs();
        let lib = open_library(fs, library)?;
        let receipt = machine
            .receipt(library, product)?
            .ok_or(LaunchError::NotInstalled)?;
        let build = receipt.build().clone();

        let product_path = library.join(product.as_str());
        let build_path = product_path.join(BUILDS).join(build.as_str());
        let product_dir = fs
            .open_dir(&lib, product.as_str())
            .map_err(unreachable(&product_path))?;
        let builds = fs
            .open_dir(&product_dir, BUILDS)
            .map_err(at(&product_path.join(BUILDS)))?;
        let build_dir = fs
            .open_dir_pinned(&builds, build.as_str())
            .map_err(at(&build_path))?;
        // The receipt must have been written for this folder (as the index
        // rebuild checks): a product copied or moved here isn't launched.
        let here = fs.path_of(&product_dir).map_err(at(&product_path))?;
        let volume = fs.volume_id(&product_dir).map_err(at(&product_path))?;
        if here.to_str() != Some(receipt.path()) || volume != receipt.volume() {
            return Err(LaunchError::Moved);
        }

        // Authenticate the descriptor from the build's own evidence (ADR 0004, step 1).
        let (evidence, descriptor) = read_evidence(fs, trust, &build_dir, &build_path)?;
        let root_count = evidence.roots.len() as u64;
        let authorised = trust
            .authorise_launch(&evidence, &descriptor)
            .map_err(LaunchError::Trust)?;
        check_record(authorised.record(), product, &build, receipt.descriptor())?;
        let record = authorised.record();
        // The signed record decides, never the build's own files.
        let check = self.is_checked(record.product());
        let track = Track::of(record);
        let descriptor = authorised.descriptor();

        // Steps 2 and 3 of "Before every launch".
        check_tree(fs, &build_dir, &build_path, descriptor)?;
        let entry = descriptor.entry();
        let exe_entry = descriptor
            .files()
            .iter()
            .find(|f| f.path() == entry.executable())
            .expect("a parsed descriptor lists its entry point");
        #[cfg(windows)]
        if !exe_entry
            .path()
            .as_str()
            .to_ascii_lowercase()
            .ends_with(".exe")
        {
            return Err(LaunchError::NotAnExe(exe_entry.path().to_string()));
        }

        // Resolve the working directory and the executable through the seam,
        // from the build's own handle.
        let build_canonical = fs.path_of(&build_dir).map_err(at(&build_path))?;
        let working_dir = match entry.working_directory() {
            None => None,
            Some(dir) => Some(open_folders(fs, &build_dir, &build_path, dir.segments())?),
        };
        let working_directory = match &working_dir {
            None => build_canonical.clone(),
            Some((dir, path)) => fs.path_of(dir).map_err(at(path))?,
        };
        let segments: Vec<&str> = entry.executable().segments().collect();
        let (exe_name, exe_parents) = segments.split_last().expect("a path has a segment");
        let exe_parent = if exe_parents.is_empty() {
            None
        } else {
            Some(open_folders(
                fs,
                &build_dir,
                &build_path,
                exe_parents.iter().copied(),
            )?)
        };
        let (parent_dir, parent_path) = match &exe_parent {
            None => (&build_dir, build_path.clone()),
            Some((dir, path)) => (dir, path.clone()),
        };
        let exe_path = parent_path.join(exe_name);
        let pinned = fs
            .open_pinned(parent_dir, exe_name)
            .map_err(at(&exe_path))?;
        verify_entry(&pinned, exe_entry, &exe_path, cancel)?;
        let pins = integrity::verify_files(
            fs,
            &build_dir,
            &build_path,
            descriptor,
            Some(exe_entry),
            cancel,
        )?;
        // Hashing a large build takes a while: list the tree and `.hub\` again,
        // so a file planted meanwhile (a DLL beside the executable, or an extra
        // entry in `.hub\`) is still refused.
        check_tree(fs, &build_dir, &build_path, descriptor)?;
        check_hub_tree(fs, &build_dir, &build_path, root_count)?;
        let program = fs
            .path_of(parent_dir)
            .map_err(at(&parent_path))?
            .join(exe_name);
        for (path, what) in [(&program, &exe_path), (&working_directory, &build_path)] {
            if !path.starts_with(&build_canonical) {
                return Err(LaunchError::Unsafe { path: what.clone() });
            }
        }

        let plan = Plan {
            program: spawnable(program, false)?,
            arguments: entry.arguments().to_vec(),
            working_directory: spawnable(working_directory, true)?,
            path: forbidden_roots(machine, library, &lib)
                .and_then(|forbidden| clean_path(std::env::var_os("PATH").as_deref(), &forbidden)),
            check,
        };
        #[cfg(windows)]
        command_line(&plan.program.to_string_lossy(), &plan.arguments)
            .map_err(LaunchError::CommandLine)?;

        if cancel.is_cancelled() {
            return Err(LaunchError::Cancelled);
        }
        // Counted as running before the lock is released, so no activation or
        // collection can remove the build between here and the start.
        let running = self.running.add(product, &build);
        let Started { mut process, pipes } = self
            .spawner
            .spawn(&plan)
            .map_err(|e| LaunchError::Spawn(e.to_string()))?;
        if check != pipes.is_some() {
            let _ = process.stop();
            return Err(LaunchError::Spawn("the launch check has no pipes".into()));
        }
        // Release file pins once the process has started so the product isn't
        // blocked from opening its own files; keep folder pins in `Launched`
        // until exit to protect the build root and descriptor subfolders
        // while the loader or runtime resolves paths inside them (Windows).
        let mut folder_pins = pins.into_folders();
        drop(pinned);
        drop(working_dir);
        drop(exe_parent);
        if cfg!(windows) {
            folder_pins.push(build_dir);
        } else {
            drop(build_dir);
        }
        let folder_pins: Option<Box<dyn Send>> = if folder_pins.is_empty() {
            None
        } else {
            Some(Box::new(folder_pins))
        };
        drop(lock);
        Ok(Launched {
            product: product.clone(),
            build,
            library: library.to_owned(),
            process: Some(process),
            check: pipes.map(|pipes| Check { track, pipes }),
            active: Some(ActiveRun {
                _running: running,
                _folder_pins: folder_pins,
            }),
        })
    }

    /// Removes the product's old builds once it has exited: every build but
    /// the active one and those still running. Run it after
    /// [`Launched::wait`]. [`LaunchError::Busy`] means an update or repair
    /// holds the lock; it collects old builds itself when it activates.
    pub fn collect_after_exit<F: Fs>(
        &self,
        machine: &Machine<F>,
        exited: &Exited,
    ) -> Result<Collected, LaunchError> {
        let lock = machine.lock(&exited.product)?;
        let running = self.running.builds(&lock);
        Ok(machine.collect_old_builds(&lock, &exited.library, &running)?)
    }
}

/// Reads `.hub\`: exactly ADR 0004's evidence files, and the roots `1..n`.
///
/// The roots are read first. If anything else in `.hub\` is missing, too
/// large or unexpected, they are still learnt ([`Trust::learn_roots`]) before
/// the launch is refused, so a revocation a damaged build carries isn't lost
/// (ADR 0004, "A newer root found at launch is kept").
pub(crate) fn read_evidence<F: Fs, S: TrustStore>(
    fs: &F,
    trust: &Trust<S>,
    build_dir: &F::Dir,
    build_path: &Path,
) -> Result<(Evidence, Vec<u8>), LaunchError> {
    let hub_path = build_path.join(HUB_FOLDER);
    let hub = fs.open_dir(build_dir, HUB_FOLDER).map_err(|e| match e {
        FsError::NotFound => {
            evidence_error(hub_path.clone(), "the build's signed evidence is missing")
        }
        other => at(&hub_path)(other),
    })?;
    let (roots, problem) = read_roots(fs, &hub, &hub_path);
    let files = match problem {
        Some(e) => Err(e),
        None => read_signed_files(fs, &hub, &hub_path),
    };
    match files {
        Ok(mut files) => {
            let mut take = |name| files.remove(name).expect("every evidence file was read");
            let evidence = Evidence {
                roots,
                record: Signed {
                    bytes: take("release.json"),
                    signature: take("release.sig"),
                },
                key_auth: Signed {
                    bytes: take("key-auth.json"),
                    signature: take("key-auth.sig"),
                },
            };
            Ok((evidence, take("descriptor.json")))
        }
        Err(e) => {
            // Whatever this says, the refusal below stands.
            if !roots.is_empty() {
                let _ = trust.learn_roots(&roots);
            }
            Err(e)
        }
    }
}

/// The release record inside `product`'s active build, or `None` if it isn't
/// installed or the record can't be read.
///
/// **Not verified**: any local user can write there. It says which version
/// the player is on, for display and for choosing the track to ask for;
/// launching and installing check the evidence themselves.
pub fn installed_record<F: Fs>(
    machine: &Machine<F>,
    library: &Path,
    product: &ProductId,
) -> Option<ReleaseRecord> {
    let fs = machine.fs();
    let receipt = machine.receipt(library, product).ok()??;
    let mut dir = fs.open_path(library).ok()?;
    for name in [
        product.as_str(),
        BUILDS,
        receipt.build().as_str(),
        HUB_FOLDER,
    ] {
        dir = fs.open_dir(&dir, name).ok()?;
    }
    let bytes = read_small(fs, &dir, library, "release.json", MAX_RECORD_LEN).ok()?;
    let record = ReleaseRecord::parse(&bytes).ok()?;
    (record.product() == product && record.build_id() == receipt.build()).then_some(record)
}

fn evidence_error(path: PathBuf, reason: &str) -> LaunchError {
    LaunchError::Evidence {
        path,
        reason: reason.to_owned(),
    }
}

/// Reads `name` in `dir`, refusing more than `max` bytes.
fn read_small<F: Fs>(
    fs: &F,
    dir: &F::Dir,
    dir_path: &Path,
    name: &str,
    max: usize,
) -> Result<Vec<u8>, LaunchError> {
    let path = dir_path.join(name);
    let (file, _) = fs.open_read(dir, name).map_err(|e| match e {
        FsError::NotFound => evidence_error(path.clone(), "missing"),
        other => at(&path)(other),
    })?;
    let bytes = read_limited(file, max).map_err(io_at(&path))?;
    if bytes.len() > max {
        return Err(evidence_error(path, "larger than allowed"));
    }
    Ok(bytes)
}

/// `.hub\roots\`: `<n>.json` and `<n>.sig` for `n` from 1 with no gap.
///
/// Returns the readable prefix `1..k` whatever else is wrong, with the first
/// problem found, so the caller can still learn a revocation in the prefix.
fn read_roots<F: Fs>(fs: &F, hub: &F::Dir, hub_path: &Path) -> (Vec<Signed>, Option<LaunchError>) {
    let roots_path = hub_path.join(ROOTS);
    let roots_dir = match fs.open_dir(hub, ROOTS) {
        Ok(dir) => dir,
        Err(FsError::NotFound) => {
            return (Vec::new(), Some(evidence_error(roots_path, "missing")));
        }
        Err(e) => return (Vec::new(), Some(at(&roots_path)(e))),
    };
    let mut problem = None;
    let mut listed = HashSet::new();
    match fs.list_strict(&roots_dir) {
        Err(e) => problem = Some(at(&roots_path)(e)),
        Ok(entries) => {
            for entry in entries {
                let path = roots_path.join(&entry.name);
                match root_file_version(&entry.name).filter(|v| *v as usize <= MAX_ROOTS) {
                    None => {
                        problem
                            .get_or_insert(evidence_error(path, "only root versions may be here"));
                    }
                    Some(_) if entry.kind != EntryKind::File => {
                        problem.get_or_insert(LaunchError::Unsafe { path });
                    }
                    Some(version) => {
                        listed.insert(version);
                    }
                }
            }
        }
    }
    // Read by name from version 1 up, until one is missing or unreadable.
    let read = |name: &str, max: usize| -> Result<Option<Vec<u8>>, LaunchError> {
        let path = roots_path.join(name);
        let file = match fs.open_read(&roots_dir, name) {
            Ok((file, _)) => file,
            Err(FsError::NotFound) => return Ok(None),
            Err(e) => return Err(at(&path)(e)),
        };
        let bytes = read_limited(file, max).map_err(io_at(&path))?;
        if bytes.len() > max {
            return Err(evidence_error(path, "larger than allowed"));
        }
        Ok(Some(bytes))
    };
    let mut roots = Vec::new();
    for version in 1..=MAX_ROOTS as u64 {
        let json = match read(&format!("{version}.json"), MAX_TRUST_DOC_LEN) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => break,
            Err(e) => {
                problem.get_or_insert(e);
                break;
            }
        };
        let signature = match read(&format!("{version}.sig"), MAX_SIGNATURE_FILE_LEN) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                problem.get_or_insert(evidence_error(
                    roots_path.join(format!("{version}.sig")),
                    "missing",
                ));
                break;
            }
            Err(e) => {
                problem.get_or_insert(e);
                break;
            }
        };
        roots.push(Signed {
            bytes: json,
            signature,
        });
    }
    let count = roots.len() as u64;
    let complete =
        count > 0 && listed.len() as u64 == count && (1..=count).all(|v| listed.contains(&v));
    if !complete {
        problem.get_or_insert(evidence_error(
            roots_path,
            "the root versions must run from 1 with no gap",
        ));
    }
    (roots, problem)
}

/// Both listings of `.hub\` must contain exactly [`EVIDENCE_FILES`] and `roots\`.
fn check_hub_listing<F: Fs>(fs: &F, hub: &F::Dir, hub_path: &Path) -> Result<(), LaunchError> {
    let mut seen = HashSet::new();
    for entry in fs.list_strict(hub).map_err(at(hub_path))? {
        let path = hub_path.join(&entry.name);
        let expected = if entry.name == ROOTS {
            EntryKind::Dir
        } else if EVIDENCE_FILES.iter().any(|(n, _)| *n == entry.name) {
            EntryKind::File
        } else {
            return Err(evidence_error(path, "only the signed evidence may be here"));
        };
        if entry.kind != expected {
            return Err(LaunchError::Unsafe { path });
        }
        seen.insert(entry.name);
    }
    for (name, _) in EVIDENCE_FILES {
        if !seen.contains(name) {
            return Err(evidence_error(hub_path.join(name), "missing"));
        }
    }
    if !seen.contains(ROOTS) {
        return Err(evidence_error(hub_path.join(ROOTS), "missing"));
    }
    Ok(())
}

fn read_signed_files<F: Fs>(
    fs: &F,
    hub: &F::Dir,
    hub_path: &Path,
) -> Result<BTreeMap<&'static str, Vec<u8>>, LaunchError> {
    check_hub_listing(fs, hub, hub_path)?;
    let mut files = BTreeMap::new();
    for (name, max) in EVIDENCE_FILES {
        files.insert(name, read_small(fs, hub, hub_path, name, max)?);
    }
    Ok(files)
}

/// `<n>.json` or `<n>.sig` with `n` a version number written plainly (no
/// sign, no leading zero), or `None`.
fn root_file_version(name: &str) -> Option<u64> {
    let stem = name
        .strip_suffix(".json")
        .or_else(|| name.strip_suffix(".sig"))?;
    let plain = !stem.is_empty()
        && stem.bytes().all(|b| b.is_ascii_digit())
        && !stem.starts_with('0')
        && stem.len() <= 4;
    plain.then(|| stem.parse().ok()).flatten()
}

/// The signed record must be the one the receipt names, for this platform.
fn check_record(
    record: &ReleaseRecord,
    product: &ProductId,
    build: &BuildId,
    descriptor: Blake3Digest,
) -> Result<(), LaunchError> {
    if record.product() != product {
        return Err(LaunchError::WrongBuild("another product"));
    }
    if record.build_id() != build {
        return Err(LaunchError::WrongBuild("another build"));
    }
    if record.descriptor().blake3() != descriptor {
        return Err(LaunchError::WrongBuild("another descriptor"));
    }
    if Some((record.os(), record.arch())) != this_platform() {
        return Err(LaunchError::WrongPlatform {
            os: record.os(),
            arch: record.arch(),
        });
    }
    Ok(())
}

/// The OS and architecture this hub runs on, as release records name them.
pub fn this_platform() -> Option<(Os, Arch)> {
    let os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Macos
    } else if cfg!(target_os = "linux") {
        Os::Linux
    } else {
        return None;
    };
    let arch = if cfg!(target_arch = "x86_64") {
        Arch::X86_64
    } else if cfg!(target_arch = "aarch64") {
        Arch::Aarch64
    } else {
        return None;
    };
    Some((os, arch))
}

/// Lists the build tree and refuses anything the descriptor doesn't name, any
/// link, and any listed file that is missing. `.hub\` was checked by
/// [`read_evidence`]. Only folders the descriptor names are entered, so
/// nothing planted makes the walk go deeper.
fn check_tree<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
) -> Result<(), LaunchError> {
    // Every folder the descriptor implies, and the files in it, by the
    // folder's path ("" for the root).
    let mut folders: BTreeMap<String, (HashSet<String>, HashSet<String>)> = BTreeMap::new();
    folders.entry(String::new()).or_default();
    for file in descriptor.files() {
        let segments: Vec<&str> = file.path().segments().collect();
        let mut parent = String::new();
        for (i, segment) in segments.iter().enumerate() {
            let last = i + 1 == segments.len();
            let entry = folders.entry(parent.clone()).or_default();
            if last {
                entry.1.insert((*segment).to_owned());
            } else {
                entry.0.insert((*segment).to_owned());
            }
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(segment);
        }
    }
    walk(fs, build_dir, build_path, "", &folders)
}

type Folders = BTreeMap<String, (HashSet<String>, HashSet<String>)>;

fn walk<F: Fs>(
    fs: &F,
    dir: &F::Dir,
    dir_path: &Path,
    rel: &str,
    folders: &Folders,
) -> Result<(), LaunchError> {
    let (subfolders, files) = &folders[rel];
    let mut found = HashSet::new();
    for entry in fs.list_strict(dir).map_err(at(dir_path))? {
        let path = dir_path.join(&entry.name);
        if rel.is_empty() && entry.name == HUB_FOLDER {
            if entry.kind != EntryKind::Dir {
                return Err(LaunchError::Unsafe { path });
            }
            continue;
        }
        let expected = if subfolders.contains(&entry.name) {
            EntryKind::Dir
        } else if files.contains(&entry.name) {
            EntryKind::File
        } else {
            return Err(LaunchError::ExtraFile { path });
        };
        if entry.kind != expected {
            return Err(LaunchError::Unsafe { path });
        }
        if expected == EntryKind::Dir {
            let child_rel = if rel.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel}/{}", entry.name)
            };
            let child = fs.open_dir(dir, &entry.name).map_err(at(&path))?;
            walk(fs, &child, &path, &child_rel, folders)?;
        }
        found.insert(entry.name);
    }
    let mut missing: Vec<&String> = subfolders
        .iter()
        .chain(files.iter())
        .filter(|n| !found.contains(*n))
        .collect();
    missing.sort();
    match missing.first() {
        Some(name) => Err(LaunchError::MissingFile {
            path: dir_path.join(name),
        }),
        None => Ok(()),
    }
}

/// Re-checks `.hub\` and `.hub\roots\`'s directory entries after hashing so
/// anything planted or removed there while the build was hashed is refused.
fn check_hub_tree<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    expected_roots: u64,
) -> Result<(), LaunchError> {
    let hub_path = build_path.join(HUB_FOLDER);
    let hub = fs.open_dir(build_dir, HUB_FOLDER).map_err(|e| match e {
        FsError::NotFound => {
            evidence_error(hub_path.clone(), "the build's signed evidence is missing")
        }
        other => at(&hub_path)(other),
    })?;
    check_hub_listing(fs, &hub, &hub_path)?;
    let roots_path = hub_path.join(ROOTS);
    let roots_dir = fs.open_dir(&hub, ROOTS).map_err(|e| match e {
        FsError::NotFound => evidence_error(roots_path.clone(), "missing"),
        other => at(&roots_path)(other),
    })?;
    let mut root_files = HashSet::new();
    for entry in fs.list_strict(&roots_dir).map_err(at(&roots_path))? {
        let path = roots_path.join(&entry.name);
        let valid = root_file_version(&entry.name).is_some_and(|v| v >= 1 && v <= expected_roots);
        if !valid {
            return Err(evidence_error(path, "only root versions may be here"));
        }
        if entry.kind != EntryKind::File {
            return Err(LaunchError::Unsafe { path });
        }
        root_files.insert(entry.name);
    }
    for version in 1..=expected_roots {
        for ext in ["json", "sig"] {
            let name = format!("{version}.{ext}");
            if !root_files.contains(&name) {
                return Err(evidence_error(roots_path.join(name), "missing"));
            }
        }
    }
    Ok(())
}

/// Opens and pins each folder in turn from `root`, refusing links: while the
/// handles are open, none of them can be renamed or replaced, so the path
/// handed to the OS keeps naming the folder that was checked.
fn open_folders<'a, F: Fs>(
    fs: &F,
    root: &F::Dir,
    root_path: &Path,
    segments: impl IntoIterator<Item = &'a str>,
) -> Result<(F::Dir, PathBuf), LaunchError> {
    let mut path = root_path.to_owned();
    let mut dir: Option<F::Dir> = None;
    for segment in segments {
        path.push(segment);
        let parent = dir.as_ref().unwrap_or(root);
        dir = Some(fs.open_dir_pinned(parent, segment).map_err(at(&path))?);
    }
    Ok((dir.expect("at least one folder"), path))
}

/// The entry executable, read through its pinned handle: its length, Unix
/// mode and BLAKE3 must be the descriptor's (ADR 0004, step 3, for the file
/// that runs first).
fn verify_entry(
    pinned: &(File, crate::install::fs::FileMeta),
    entry: &FileEntry,
    path: &Path,
    cancel: &Cancel,
) -> Result<(), LaunchError> {
    let (file, meta) = pinned;
    let wanted = || !cancel.is_cancelled();
    let mut buffer = vec![0u8; 1024 * 1024];
    if integrity::check_file_while(file, meta, entry, path, &mut buffer, &wanted)? {
        Ok(())
    } else {
        Err(LaunchError::Cancelled)
    }
}

/// Every folder whose `PATH` entries are dropped: the Libraries known
/// without the index and those the index lists, the one launched from, and
/// its canonical path. `None` if the index can't be read, so the list would
/// be incomplete.
fn forbidden_roots<F: Fs>(
    machine: &Machine<F>,
    library: &Path,
    lib: &F::Dir,
) -> Option<Vec<PathBuf>> {
    let mut roots: Vec<PathBuf> = machine.libraries().to_vec();
    match machine.index() {
        Ok(loaded) => roots.extend(loaded.index.libraries().iter().map(PathBuf::from)),
        // Without the full list, no entry can be shown to be outside every
        // Library: the product gets no `PATH` at all.
        Err(_) => return None,
    }
    roots.push(library.to_owned());
    if let Ok(canonical) = machine.fs().path_of(lib) {
        roots.push(canonical);
    }
    Some(roots)
}

/// The hub's `PATH` with every entry inside `forbidden` dropped (ADR 0004,
/// "DLL search": no Library folders), and, since spellings are compared
/// rather than resolved (resolving a network entry would touch the network),
/// every entry whose spelling could hide where it leads: relative entries,
/// `.` or `..` components, and on Windows anything but a plain `C:\…` path
/// (no UNC, `\\?\` or device paths), 8.3 short names (`~`), and names
/// ending in a dot or space. `None` if nothing is left.
pub fn clean_path(path: Option<&OsStr>, forbidden: &[PathBuf]) -> Option<OsString> {
    let kept: Vec<PathBuf> = std::env::split_paths(path?)
        .filter(|entry| plain_entry(entry))
        .filter(|entry| !forbidden.iter().any(|root| inside(entry, root)))
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()
}

/// Whether a `PATH` entry is spelled so plainly that comparing it names
/// where it leads.
fn plain_entry(entry: &Path) -> bool {
    let Some(text) = entry.to_str() else {
        return false;
    };
    if !entry.is_absolute() {
        return false;
    }
    let segments = || text.split(['/', '\\']).filter(|s| !s.is_empty());
    if segments().any(|s| s == "." || s == "..") {
        return false;
    }
    if cfg!(windows) {
        let bytes = text.as_bytes();
        let disk = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        let odd_name = segments()
            .skip(1)
            .any(|s| s.ends_with(['.', ' ']) || s.contains('~'));
        return disk && !odd_name;
    }
    true
}

/// Whether `path` is `root` or inside it. On Windows, paths compare without
/// case, and `\\?\C:\` is `C:\`.
fn inside(path: &Path, root: &Path) -> bool {
    let norm = |p: &Path| -> Vec<String> {
        let p = plain_form(p);
        p.components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| {
                let s = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) { s.to_lowercase() } else { s }
            })
            .collect()
    };
    let (path, root) = (norm(path), norm(root));
    !root.is_empty() && path.len() >= root.len() && path[..root.len()] == root[..]
}

#[cfg(windows)]
fn plain_form(path: &Path) -> PathBuf {
    windows::plain_form(path).unwrap_or_else(|| path.to_owned())
}

#[cfg(not(windows))]
fn plain_form(path: &Path) -> PathBuf {
    path.to_owned()
}

/// A canonical path in the form `CreateProcessW` takes.
#[cfg(windows)]
fn spawnable(path: PathBuf, directory: bool) -> Result<PathBuf, LaunchError> {
    windows::spawnable(&path, directory)
}

#[cfg(not(windows))]
fn spawnable(path: PathBuf, _directory: bool) -> Result<PathBuf, LaunchError> {
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medsim_always_has_the_launch_check() {
        let id = |id| ProductId::parse(id).unwrap();
        let (medsim, test_app) = (id("medsim"), id("hub-test-app"));
        let launcher = Launcher::new();
        assert!(launcher.is_checked(&medsim) && !launcher.is_checked(&test_app));
        let launcher = launcher.with_checked(vec![test_app.clone()]);
        assert!(launcher.is_checked(&medsim) && launcher.is_checked(&test_app));
    }

    #[test]
    fn root_files_are_plain_version_numbers() {
        assert_eq!(root_file_version("1.json"), Some(1));
        assert_eq!(root_file_version("12.sig"), Some(12));
        for bad in [
            "0.json",
            "01.json",
            "+1.json",
            "1.txt",
            ".json",
            "1",
            "99999.json",
        ] {
            assert_eq!(root_file_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_builds_own_faults_need_repair() {
        use crate::trust::Source;
        let path = || PathBuf::from("x");
        for yes in [
            LaunchError::Tampered { path: path() },
            LaunchError::ExtraFile { path: path() },
            LaunchError::Trust(TrustError::EpochRevoked),
            LaunchError::Trust(TrustError::RootUnverified {
                from: Source::Evidence,
                version: 2,
            }),
            LaunchError::Install(InstallError::BadReceipt {
                path: path(),
                message: String::new(),
            }),
        ] {
            assert!(yes.needs_repair(), "{yes:?}");
        }
        for no in [
            LaunchError::Busy,
            LaunchError::Elevated,
            LaunchError::LibraryMissing { path: path() },
            LaunchError::InUse { path: path() },
            LaunchError::Unreachable {
                path: path(),
                message: String::new(),
            },
            LaunchError::Trust(TrustError::Store {
                from: Source::Checkpoint,
                message: String::new(),
            }),
            LaunchError::Trust(TrustError::RootUnverified {
                from: Source::Checkpoint,
                version: 2,
            }),
            LaunchError::Trust(TrustError::HubTooOld {
                needed: crate::record::HubVersion::parse("9.0.0").unwrap(),
                hub: crate::record::HubVersion::current(),
            }),
            LaunchError::from(InstallError::Unsafe { path: path() }),
            LaunchError::Io {
                path: path(),
                message: String::new(),
            },
        ] {
            assert!(!no.needs_repair(), "{no:?}");
        }
    }

    #[test]
    fn running_builds_count_each_launch() {
        let set = RunningBuilds::default();
        let p = ProductId::parse("hub-test-app").unwrap();
        let b = BuildId::parse("v1").unwrap();
        let first = set.add(&p, &b);
        let second = set.add(&p, &b);
        assert_eq!(set.builds_of(&p), std::slice::from_ref(&b));
        drop(first);
        assert_eq!(set.builds_of(&p), std::slice::from_ref(&b));
        drop(second);
        assert!(set.builds_of(&p).is_empty());
        assert!(!set.is_running(&p));
    }

    #[cfg(unix)]
    #[test]
    fn path_loses_relative_entries_and_libraries() {
        let path = OsString::from(
            "/usr/bin:.:bin:/lib/Library/app:/lib/Library:/lib/Libraryx:/opt:/usr/../lib/Library:/usr/./bin",
        );
        let cleaned = clean_path(Some(&path), &[PathBuf::from("/lib/Library/")]).unwrap();
        assert_eq!(cleaned, "/usr/bin:/lib/Libraryx:/opt");
        assert_eq!(clean_path(Some(OsStr::new(".")), &[]), None);
        assert_eq!(clean_path(None, &[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn path_loses_relative_entries_and_libraries() {
        let path = OsString::from(
            r"C:\Windows\system32;.;bin;C:\Program Files\BuildMed\Library\app;c:\program files\buildmed\library;C:\Tools;C:\Tools\..\Program Files\BuildMed\Library;C:\PROGRA~1\BuildMed\Library;C:\Shared.\bin;C:\Shared \bin;\\server\share\bin;\\?\C:\Program Files\BuildMed\Library;\\.\C:\x",
        );
        let cleaned = clean_path(
            Some(&path),
            &[PathBuf::from(r"\\?\C:\Program Files\BuildMed\Library")],
        )
        .unwrap();
        assert_eq!(cleaned, r"C:\Windows\system32;C:\Tools");
    }
}
