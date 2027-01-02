//! Install, progress and Play for the Hub Test App (#18; ADR 0001).
//!
//! The engine moves every byte; this module only drives it and tells the
//! webview what each product is doing. The webview gets a [`ProductView`]
//! from [`Library::products`] and then one on the `hub://product` event
//! each time it changes. Progress comes from the engine's coalesced events
//! (at most every 250 ms). The tester key never leaves Rust: a Worker source
//! reads it from the key store here.
//!
//! - **Install** fetches the release's signed evidence, checks it with
//!   [`Trust::accept`], fetches and checks the build descriptor, and offers
//!   the "Install to" figures ([`InstallOffer`]). Installing then takes the
//!   product's lock, stages the download, and activates it.
//! - **Pause** stops the download; staging keeps what arrived, and Resume
//!   picks up from there. **Cancel** stops it and discards staging.
//! - **Cloudflare's daily quota** (error 1027, #42) pauses the download until
//!   just after 00:00 UTC, says so, and resumes by itself then.
//! - **Play** launches the active build; the product shows as running until
//!   it and everything it started have exited, then old builds are collected.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hub_engine::digest::Blake3Digest;
use hub_engine::download::{
    self, Cancel, DownloadError, Event, FolderSource, NoPass, ObjectKey, Options, Passes, Phase,
    Progress, Source, SourceError, Track, WorkerSource,
};
use hub_engine::id::ProductId;
use hub_engine::install::fs::{Fs, FsError, OsFs};
use hub_engine::install::{InstallError, Machine, SPACE_RESERVE};
use hub_engine::launch::pass::{Answered, Limits, NoStart, PassIssuer, REFUSED_EXIT, Refusal};
use hub_engine::launch::{
    LaunchError, Launched, Launcher, OsSpawner, Spawn, installed_record, this_platform,
};
use hub_engine::licences::Licence;
use hub_engine::record::ReleaseRecord;
use hub_engine::repair::{self, RepairError};
use hub_engine::tester_key::{KeyStore, StoreError, TesterKeys};
use hub_engine::trust::{AcceptedRelease, Signed, Trust, TrustError};
use hub_engine::uninstall::{self, UninstallError};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};

use crate::config::{Config, Setup, SourceConfig};
use crate::trust_store::HubTrustStore;

mod folders;
mod throttle;
mod updates;
mod version;

pub use folders::{DownloadPrefs, LibraryInfo};
use throttle::Throttled;
use updates::Update;
pub use version::{Availability, InstalledVersion, Version, Versions};

/// The products the hub can install.
pub const INSTALLABLE: [&str; 2] = ["medsim", "hub-test-app"];
/// The ones with a Release version. MedSim has only Development so far.
const RELEASED: [&str; 1] = ["hub-test-app"];
/// The ones whose program needs AVX2 and FMA, and can't start without them.
const NEEDS_AVX2_FMA: [&str; 1] = ["medsim"];
/// The event every [`ProductView`] change goes out on.
pub const EVENT: &str = "hub://product";

// ---- What the webview sees ----

/// One product's state, as the webview renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductView {
    pub product: String,
    #[serde(flatten)]
    pub state: ProductState,
    /// Whether the player lets it update by itself.
    pub auto_update: bool,
    /// The version text of an update that can be installed.
    pub update: Option<String>,
    /// What the player can choose between.
    pub versions: Versions,
    /// The version installed now, if any and if its record can be read.
    pub installed: Option<InstalledVersion>,
    /// The version a running or stopped job is for.
    pub target: Option<Version>,
    /// Whether this PC's processor can run the product at all.
    pub cpu_supported: bool,
}

/// What a product is doing. Tagged by `state` on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProductState {
    /// Installs aren't possible in this build or on this machine.
    Unavailable {
        message: String,
    },
    NotInstalled,
    /// Fetching the release and taking the product's lock.
    Preparing {
        repair: bool,
    },
    Installing {
        step: Step,
        done_bytes: u64,
        total_bytes: u64,
        downloaded_bytes: u64,
    },
    /// Verifying and restoring an installed product's active build (#21).
    Repairing {
        step: Step,
        done_bytes: u64,
        total_bytes: u64,
        downloaded_bytes: u64,
    },
    /// Removing an installed product's managed files and updating the index (#22).
    Uninstalling,
    /// Stopped by the player (`resume_at` is `None`) or by the daily quota
    /// until `resume_at` (Unix seconds). `repair` is set when the stopped run
    /// is a repair, so Resume calls `product_repair` rather than
    /// `install_start` (#117). `version` is what it was downloading, and
    /// `folder` is set if a build is installed, so Play still works.
    Paused {
        version: Version,
        folder: Option<String>,
        done_bytes: u64,
        total_bytes: u64,
        resume_at: Option<u64>,
        repair: bool,
    },
    /// `repaired`: the run that just ended was a repair that finished, so
    /// the webview can say so. A cancelled or refused repair leaves it unset
    /// (#117).
    Installed {
        folder: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        repaired: bool,
    },
    /// Checking the build, then the licence, before a product with the launch
    /// check may start. [`Library::cancel_play`] stops it.
    Starting {
        folder: String,
    },
    Running {
        folder: String,
    },
    /// The last operation failed. `folder` is set if a build is still
    /// installed there, so Play still works; `partial` says what was stopped
    /// if its files are kept. Resume continues that, and Cancel discards it.
    Failed {
        error: UiError,
        folder: Option<String>,
        partial: Option<JobKind>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Checking,
    Downloading,
    Finishing,
    /// Activating: placing the files in the build folder.
    Installing,
}

/// The "Install to" dialog's figures (#18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallOffer {
    pub product: String,
    pub version: String,
    /// The Library the product goes in.
    pub library: String,
    /// The product's own folder in it.
    pub folder: String,
    /// What it downloads: each distinct chunk once, as stored, apart from
    /// those the installed build has.
    pub download_bytes: u64,
    /// What the installed build holds.
    pub installed_bytes: u64,
    /// Free space on the Library's volume, if it could be read.
    pub free_bytes: Option<u64>,
    /// Whether the free space covers the install and the engine's reserve.
    pub enough_space: bool,
    pub auto_update: bool,
}

/// What [`Library::uninstall`] left untouched (player or unmanaged files) and
/// any non-fatal warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UninstallOutcome {
    pub folder_removed: bool,
    pub left_behind: Vec<LeftBehindView>,
    pub warnings: Vec<String>,
}

/// One unmanaged or locked entry uninstall left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftBehindView {
    pub path: String,
    /// Why it was kept, for the webview to word (#117).
    pub kind: KeptKind,
    /// The engine's own reason.
    pub reason: String,
}

/// Why uninstall kept an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptKind {
    /// BuildMed Hub didn't install it (player data, say), so it stays.
    Unmanaged,
    /// Something had it open, so it couldn't be removed.
    InUse,
    /// It couldn't be removed for another reason.
    Other,
}

impl KeptKind {
    /// Reads the engine's reason. The engine reports a reason as text: its
    /// own fixed sentences for entries it doesn't manage, and an `FsError`'s
    /// message for one it couldn't remove.
    pub fn of(reason: &str) -> Self {
        if reason.contains("unmanaged")
            || reason.contains("not a managed")
            || reason.contains("isn't a BuildMed product ID")
        {
            Self::Unmanaged
        } else if reason.contains(&FsError::InUse.to_string()) {
            Self::InUse
        } else {
            Self::Other
        }
    }
}

/// An error the webview shows: a kind it can branch on, a sentence for the
/// player, and the engine's own detail. None of them ever holds the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiError {
    pub kind: ErrorKind,
    pub message: String,
    pub detail: Option<String>,
    /// For [`ErrorKind::Quota`]: when downloads resume (Unix seconds).
    pub resume_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No tester key, or one the Worker doesn't know: ask for a key.
    NoKey,
    KeyRevoked,
    /// The source couldn't be reached through every retry.
    Offline,
    /// Cloudflare's daily download quota is used up until `resume_at`.
    Quota,
    DiskFull,
    /// Something failed its signature or hash check.
    Verification,
    /// The source has no such release.
    NotFound,
    /// Another operation on this product is running.
    Busy,
    /// The product (or something it started) is still running or holds its
    /// files open: close it, then try again (#117).
    InUse,
    /// The installed build can't be checked against its signed record, so
    /// it can't be repaired in place: uninstall it and install it again (#117).
    NeedsReinstall,
    /// The chosen folder can't be used.
    Folder,
    /// The machine folders setup makes are missing or unsafe.
    Setup,
    /// Installs aren't set up in this build.
    Unavailable,
    /// The build needs a newer hub: update BuildMed Hub.
    HubTooOld,
    /// Nobody is signed in, or the session has ended.
    SignIn,
    /// The account has no licence for this.
    Licence,
    /// It has one without Development. The same as [`Self::Licence`] to the
    /// webview.
    #[serde(rename = "licence")]
    NotIncluded,
    /// The licence couldn't be checked now; trying again may work.
    LicenceCheck,
    Other,
}

impl UiError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail: None,
            resume_at: None,
        }
    }

    pub(crate) fn with(mut self, detail: impl ToString) -> Self {
        self.detail = Some(detail.to_string());
        self
    }
}

// ---- Errors, in the player's words ----

const NO_KEY: &str = "A tester key is needed to download products. Paste the key you were given in Settings, Account.";
const KEY_UNKNOWN: &str = "The download service doesn't recognise your tester key. Check or remove it in Settings, Account, or ask BuildMed for a new one.";
const KEY_REVOKED: &str = "Your tester key was revoked. Remove it in Settings, Account: products you have a licence for don't need one. Otherwise, ask BuildMed for a new key.";
const OFFLINE: &str = "BuildMed Hub can't reach the download service. Check your internet connection, then try again.";
const DISK_FULL: &str =
    "There isn't enough free space in this Library. Free some space or choose another folder.";
const VERIFICATION: &str = "A download failed its security check, so nothing was installed. Try again; if it keeps happening, tell BuildMed.";
const CPU_UNSUPPORTED: &str = "This PC's processor can't run this product: it needs the AVX2 and FMA instructions, which this processor doesn't have.";
const NOT_YET: &str = "This version isn't available yet.";
const NOT_INCLUDED: &str = "Your licence doesn't include the Development version of this product.";
const NO_LICENCE: &str = "You need a licence to install this product.";
const NOT_CHECKED: &str = "BuildMed Hub hasn't been able to check your licence yet. Check your internet connection, then try again.";
const ALREADY_INSTALLED: &str =
    "This product is already installed in another Library. Uninstall it there first.";
const STOPPED_FIRST: &str = "A stopped download or repair is kept. Resume or cancel it first.";
const NOT_FOUND: &str = "This product isn't available for download yet.";
const BUSY: &str = "BuildMed Hub is already working on this product. Wait for it to finish.";
const SETUP: &str =
    "BuildMed Hub's folders are missing or damaged. Run BuildMed Hub's setup again to repair them.";
/// The product is running, or something still holds its files open.
const IN_USE: &str = "The product is still running, or something it started still has its files open. Close it, then try again.";
const ONLY_OLDER: &str = "Only an older version of this product can be downloaded right now, so it wasn't repaired. Try again later; if it keeps happening, tell BuildMed.";
const OTHER: &str = "Something went wrong. Try again; if it keeps happening, tell BuildMed.";

/// Whether an I/O message is Windows' or Unix's "disk full".
fn is_disk_full(message: &str) -> bool {
    // ERROR_HANDLE_DISK_FULL (39), ERROR_DISK_FULL (112), ENOSPC (28 on Linux and macOS).
    ["(os error 39)", "(os error 112)"]
        .iter()
        .any(|code| message.contains(code))
        || (cfg!(unix) && message.contains("(os error 28)"))
}

pub fn download_error(error: &DownloadError) -> UiError {
    use ErrorKind as K;
    let e = match error {
        DownloadError::Source { error, .. } => match error {
            SourceError::KeyRejected => UiError::new(K::NoKey, KEY_UNKNOWN),
            SourceError::KeyRevoked => UiError::new(K::KeyRevoked, KEY_REVOKED),
            SourceError::NoPass(why) => no_pass(*why),
            SourceError::NotFound => UiError::new(K::NotFound, NOT_FOUND),
            SourceError::DailyQuota { resume_at } => quota(*resume_at),
            _ => UiError::new(K::Other, OTHER),
        },
        DownloadError::DailyQuota { resume_at } => quota(*resume_at),
        DownloadError::Unavailable { .. } => UiError::new(K::Offline, OFFLINE),
        DownloadError::Corrupt { .. }
        | DownloadError::Descriptor(_)
        | DownloadError::FileMismatch { .. } => UiError::new(K::Verification, VERIFICATION),
        DownloadError::Io { message, .. } if is_disk_full(message) => {
            UiError::new(K::DiskFull, DISK_FULL)
        }
        DownloadError::UnsafeStaging { .. } | DownloadError::Io { .. } => {
            UiError::new(K::Other, OTHER)
        }
        DownloadError::Cancelled => UiError::new(K::Other, "The download was stopped."),
    };
    e.with(error)
}

/// Why the account's licence downloads nothing.
fn no_pass(why: NoPass) -> UiError {
    use ErrorKind as K;
    match why {
        NoPass::NoLicence => UiError::new(K::Licence, NO_LICENCE),
        NoPass::DevelopmentNotIncluded => UiError::new(K::NotIncluded, NOT_INCLUDED),
        NoPass::SignInRequired => UiError::new(
            K::SignIn,
            "Your sign-in has ended. Sign in again, then try again.",
        ),
        NoPass::ClockWrong => UiError::new(
            K::LicenceCheck,
            "The secure connection to BuildMed failed. Check that this PC's date and time are right, then try again.",
        ),
        NoPass::NotAccepted => UiError::new(
            K::LicenceCheck,
            "The download service didn't accept your licence. Try again later; if it keeps happening, tell BuildMed.",
        ),
        NoPass::NotCovered => UiError::new(
            K::LicenceCheck,
            "Your licence doesn't cover this download any more, usually because a newer version is out. Try again; if it keeps happening, tell BuildMed.",
        ),
    }
}

fn quota(resume_at: u64) -> UiError {
    let mut e = UiError::new(
        ErrorKind::Quota,
        "Today's download limit is used up. Downloads resume just after midnight UTC.",
    );
    e.resume_at = Some(resume_at);
    e
}

pub fn trust_error(error: &TrustError) -> UiError {
    if let TrustError::HubTooOld { needed, .. } = error {
        return UiError::new(
            ErrorKind::HubTooOld,
            format!(
                "This version needs BuildMed Hub {needed} or newer. Update BuildMed Hub first."
            ),
        )
        .with(error);
    }
    let message = match error {
        TrustError::Expired(_) => {
            "This release has expired, so it can't be installed. Try again later."
        }
        TrustError::Store { .. } => OTHER,
        _ => VERIFICATION,
    };
    let kind = match error {
        TrustError::Store { .. } => ErrorKind::Other,
        _ => ErrorKind::Verification,
    };
    UiError::new(kind, message).with(error)
}

pub fn install_error(error: &InstallError) -> UiError {
    use ErrorKind as K;
    let e = match error {
        InstallError::Busy => UiError::new(K::Busy, BUSY),
        InstallError::BuildInUse { .. } => UiError::new(K::InUse, IN_USE),
        InstallError::NoSpace { .. } => UiError::new(K::DiskFull, DISK_FULL),
        InstallError::Io { message, .. } if is_disk_full(message) => {
            UiError::new(K::DiskFull, DISK_FULL)
        }
        InstallError::State { .. } | InstallError::LockUnavailable { .. } => {
            UiError::new(K::Setup, SETUP)
        }
        InstallError::EvidenceMismatch | InstallError::Missing { .. } => {
            UiError::new(K::Verification, VERIFICATION)
        }
        InstallError::Unsafe { .. } => UiError::new(
            K::Folder,
            "This folder contains a link or shortcut folder, so BuildMed Hub won't install there. Choose another folder.",
        ),
        _ => UiError::new(K::Other, OTHER),
    };
    e.with(error)
}

pub fn launch_error(error: &LaunchError) -> UiError {
    use ErrorKind as K;
    // The engine says which refusals the build's files are to blame for;
    // only those are fixed by Repair (#117).
    if error.needs_repair() {
        return UiError::new(
            K::Verification,
            "The installed files failed their security check, so the product wasn't started. Repair it to restore them.",
        )
        .with(error);
    }
    let e = match error {
        LaunchError::Busy => UiError::new(K::Busy, BUSY),
        LaunchError::InUse { .. } => UiError::new(
            K::Busy,
            "Another program is using this product's files (for example antivirus or backup software). Try again in a moment.",
        ),
        LaunchError::LibraryMissing { .. } => UiError::new(
            K::Folder,
            "This product's Library folder isn't available. Check that the drive is connected.",
        ),
        LaunchError::Install(e) => return install_error(e),
        LaunchError::NotInstalled => UiError::new(K::Other, "This product isn't installed."),
        LaunchError::Elevated | LaunchError::ElevationUnknown(_) => UiError::new(
            K::Other,
            "BuildMed Hub is running as administrator, so it won't start products. Restart it normally.",
        ),
        // The hub's own trust state failed, not the build: Repair can't fix
        // it. `trust_error` words a hub-store failure; the rest are said
        // for a launch, not as a failed download, and never offer Repair.
        LaunchError::Trust(e @ (TrustError::Store { .. } | TrustError::HubTooOld { .. })) => {
            return trust_error(e);
        }
        LaunchError::Trust(_) => UiError::new(
            K::Other,
            "BuildMed Hub couldn't check this product against its own security records, so it wasn't started. Restart BuildMed Hub and try again; if it keeps happening, tell BuildMed.",
        ),
        _ => UiError::new(K::Other, OTHER),
    };
    e.with(error)
}

/// Why a product with the launch check got no pass, in the player's words. The
/// product itself exits without saying anything.
pub fn refusal_error(refusal: &Refusal) -> UiError {
    use ErrorKind as K;
    let e = match refusal {
        Refusal::NoLicence => UiError::new(
            K::Licence,
            "Your account has no current licence for this product. If yours has ended, ask BuildMed for a new one.",
        ),
        Refusal::DevelopmentNotIncluded => UiError::new(
            K::NotIncluded,
            "You need a licence that includes Development to play this version.",
        ),
        Refusal::SignInRequired => UiError::new(
            K::SignIn,
            "Your sign-in has ended. Sign in again, then press Play.",
        ),
        Refusal::RateLimited => UiError::new(
            K::LicenceCheck,
            "That was too many starts in a short time. Wait a minute, then try again.",
        ),
        Refusal::Offline => UiError::new(
            K::LicenceCheck,
            "Your licence is checked online each time this product starts, and BuildMed can't be reached. Check your internet connection, then try again.",
        ),
        Refusal::ClockWrong => UiError::new(
            K::LicenceCheck,
            "Your licence is checked online each time this product starts, and the secure connection failed. Check that this PC's date and time are right, then try again.",
        ),
        Refusal::UpdateHub => UiError::new(
            K::HubTooOld,
            "This version needs a newer BuildMed Hub. Update BuildMed Hub, then try again.",
        ),
        Refusal::Cancelled | Refusal::Unavailable | Refusal::Other(_) => UiError::new(
            K::LicenceCheck,
            "BuildMed can't check licences right now. Try again in a few minutes.",
        ),
    };
    e.with(refusal)
}

const NOT_SIGNED_IN: &str = "Sign in to your BuildMed account to play this product.";
const NO_LICENCE_CHECK: &str =
    "This build of BuildMed Hub can't check licences, so it can't start this product.";
const DIDNT_START: &str = "The product didn't start as it should, so BuildMed Hub closed it. Try again; if it keeps happening, repair it.";
const PASS_NOT_TAKEN: &str = "Your licence is fine, but the product didn't accept the check. Install its newest version or update BuildMed Hub; if it keeps happening, tell BuildMed.";

/// Whether a part of a build isn't offered any more: deleted, or outside what
/// the account's download pass covers.
fn is_withdrawn(error: &DownloadError) -> bool {
    matches!(
        error,
        DownloadError::Source {
            error: SourceError::NotFound | SourceError::NoPass(NoPass::NotCovered),
            ..
        }
    )
}

fn repair_error(error: &RepairError) -> Failure {
    use ErrorKind as K;
    match error {
        RepairError::Download(e) => Failure::Download(e.clone()),
        RepairError::Install(e) => Failure::Ui(install_error(e)),
        RepairError::Trust(e) => Failure::Ui(trust_error(e)),
        RepairError::BuildInUse { .. } => Failure::Ui(UiError::new(K::InUse, IN_USE).with(error)),
        RepairError::NotInstalled => {
            Failure::Ui(UiError::new(K::Other, "This product isn't installed.").with(error))
        }
        RepairError::WrongPlatform { .. } => Failure::Ui(
            UiError::new(K::Unavailable, "This build isn't for this computer.").with(error),
        ),
        RepairError::NeedsReinstall(_) => Failure::Ui(
            UiError::new(
                K::NeedsReinstall,
                "The installed files can't be checked against their signed record, so they can't be repaired. Uninstall the product, then install it again.",
            )
            .with(error),
        ),
        RepairError::StagedCorrupt { .. } => {
            Failure::Ui(UiError::new(K::Verification, VERIFICATION).with(error))
        }
        RepairError::Io { message, .. } if is_disk_full(message) => {
            Failure::Ui(UiError::new(K::DiskFull, DISK_FULL).with(error))
        }
        RepairError::Io { .. } => Failure::Ui(UiError::new(K::Other, OTHER).with(error)),
    }
}

pub fn uninstall_error(error: &UninstallError) -> UiError {
    use ErrorKind as K;
    match error {
        UninstallError::Install(e) => install_error(e),
        UninstallError::Trust(e) => trust_error(e),
        UninstallError::NotInstalled => {
            UiError::new(K::Other, "This product isn't installed.").with(error)
        }
        UninstallError::BuildInUse { .. } => UiError::new(K::InUse, IN_USE).with(error),
        UninstallError::Unverified { .. } => UiError::new(
            K::Verification,
            "This product folder couldn't be verified as a BuildMed install, so nothing was removed.",
        )
        .with(error),
    }
}

/// What can stop an install.
enum Failure {
    Download(DownloadError),
    Ui(UiError),
}

impl From<DownloadError> for Failure {
    fn from(e: DownloadError) -> Self {
        Self::Download(e)
    }
}

impl From<UiError> for Failure {
    fn from(e: UiError) -> Self {
        Self::Ui(e)
    }
}

impl From<&InstallError> for Failure {
    fn from(e: &InstallError) -> Self {
        Self::Ui(install_error(e))
    }
}

// ---- Where products come from ----

/// The configured source, as one type the engine can stage from.
enum AnySource {
    Folder(FolderSource),
    Worker(WorkerSource),
}

impl Source for AnySource {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        match self {
            Self::Folder(s) => s.fetch(key, buf, limit).await,
            Self::Worker(s) => s.fetch(key, buf, limit).await,
        }
    }
}

/// The player's choices, kept in the hub's per-user folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Per product; a product not listed updates automatically.
    auto_update: BTreeMap<String, bool>,
    /// The version last installed, per product: what Repair reinstalls when
    /// the build's own record can't be read.
    versions: BTreeMap<String, Version>,
    /// Libraries the player installed into or added, besides the default one.
    libraries: Vec<PathBuf>,
    /// The Library new installs go to, if not `%ProgramFiles%\BuildMed\Library`.
    default_library: Option<PathBuf>,
    /// Whether a new install updates automatically; on if unset.
    default_auto_update: Option<bool>,
    /// The download speed limit in bytes per second, if any.
    download_limit: Option<u64>,
}

// ---- The service ----

type Emit = Box<dyn Fn(&ProductView) + Send + Sync>;

/// What one product is doing in this hub.
#[derive(Default)]
struct Entry {
    state: Option<ProductState>,
    /// The running install, if any. It stays until its terminal state is
    /// published, so no second install can start in between.
    job: Option<Job>,
    /// The Library the product is installed in, if it is.
    installed: Option<PathBuf>,
    /// The version installed there.
    installed_version: Option<InstalledVersion>,
    /// The last progress seen, shown while paused.
    progress: Option<(u64, u64)>,
    /// A stopped download, for Resume and Cancel. While it is here, the
    /// product's state shows it (when nothing else is going on), so the player
    /// can always finish it or get rid of it.
    partial: Option<Partial>,
    /// Bumped by every install run and by Cancel, so a stale quota timer or
    /// a superseded run publishes nothing.
    generation: u64,
    /// Play is checking the build and starting it.
    launching: bool,
    /// Stops that start, until the product runs (with its pass, if it needs one).
    start_cancel: Option<Cancel>,
    /// That start was refused, and its product is being seen out: from here on
    /// it starts nothing.
    ending: bool,
    /// Cancel is deleting a stopped download.
    discarding: bool,
    /// A check is clearing out old downloads (`updates`). Whatever needs the
    /// product's lock waits for it: Play in [`Library::play_now`], the rest
    /// with [`Library::cleared`].
    clearing: bool,
    /// Uninstall is removing the product.
    uninstalling: bool,
    /// An update found for the installed build.
    update: Option<Update>,
    /// The build whose update the player cancelled. It waits for them until
    /// the hub restarts, whatever becomes of `update` meanwhile.
    skipped: Option<Blake3Digest>,
}

#[derive(Clone, Debug)]
struct Partial {
    kind: JobKind,
    /// Where Resume continues.
    library: PathBuf,
    version: Version,
    places: Vec<Place>,
    /// The build it downloads, once known.
    release: Option<Blake3Digest>,
    /// When the daily quota lets it go on by itself.
    resume_at: Option<u64>,
    /// The player started it and Play stopped it: it goes on when the product
    /// has closed. An update that started by itself starts anew instead.
    for_play: bool,
}

/// A staging folder a download may have left: its Library and the build
/// descriptor's digest.
type Place = (PathBuf, Blake3Digest);

/// What a job does to the product's files.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Install,
    Repair,
}

struct Job {
    kind: JobKind,
    version: Version,
    generation: u64,
    /// [`Library::signed_out`] when it began.
    signed_out: u64,
    cancel: Cancel,
    stop: Stop,
    /// Activation has begun: it can't be stopped halfway, so Pause and
    /// Cancel are refused from here on.
    activating: bool,
    places: Vec<Place>,
    /// The build it downloads, once known.
    release: Option<Blake3Digest>,
    /// It started by itself, so a failure isn't shown (`updates`).
    quiet: bool,
    /// It continues a stopped download, which stays if this run fails too.
    resumed: bool,
}

/// Who starts a job. All but the player's own need something to be so still
/// at the moment the product is claimed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Start {
    Player,
    /// The quota timer of that run: its download still waits for it.
    Quota(u64),
    /// The product has closed: the download Play stopped is still there.
    AfterPlay,
    /// An update may still start by itself.
    Update,
}

/// Why a job should stop. A later one never overrules a greater one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Stop {
    None,
    /// The product is to start, and the job goes on afterwards; or updates no
    /// longer start by themselves, and this is one.
    Yield,
    Pause,
    Cancel,
}

impl Job {
    fn request_stop(&mut self, stop: Stop) -> Result<(), UiError> {
        if self.activating {
            return Err(UiError::new(ErrorKind::Busy, NOT_STOPPABLE));
        }
        self.stop = self.stop.max(stop);
        self.cancel.cancel();
        Ok(())
    }
}

/// The product service behind the Tauri commands.
pub struct Library<P: Spawn = OsSpawner> {
    setup: Result<Setup, String>,
    keys: Result<TesterKeys<Box<dyn KeyStore>>, StoreError>,
    settings_path: Option<PathBuf>,
    settings: Mutex<Settings>,
    /// The download speed limit (bytes per second, `0` for none), shared
    /// with running downloads.
    limit: Arc<AtomicU64>,
    launcher: Launcher<P>,
    issuer: Option<Arc<dyn PassIssuer>>,
    /// How many accounts have signed out, so that what fails for one isn't
    /// said to the next.
    signed_out: AtomicU64,
    /// Downloads with the account's licence.
    passes: Option<Arc<Passes>>,
    /// This account's licences, once read.
    licences: Mutex<Option<Vec<Licence>>>,
    limits: Limits,
    options: Options,
    now: fn() -> u64,
    /// Whether the processor has AVX2 and FMA.
    avx2_fma: fn() -> bool,
    entries: Mutex<BTreeMap<String, Entry>>,
    closing: AtomicBool,
    job_finished: Notify,
    /// Serialises this hub's trust-state reads and writes (accepting a
    /// release, learning roots, authorising a launch).
    trust_lock: Mutex<()>,
    /// One update check at a time.
    checking: tokio::sync::Mutex<()>,
    /// Stands in for a product that this hub didn't start, which only Windows
    /// can tell.
    #[cfg(test)]
    opened_elsewhere: AtomicBool,
    emit: Emit,
    /// Called after a product that Play started is gone.
    exited: Box<dyn Fn() + Send + Sync>,
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Asks the processor, and whether the OS lets programs use them.
fn avx2_fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

/// A path the engine reported (the index, `path_of`), in its plain `C:\…`
/// form, without touching the filesystem.
fn plain_text(raw: &str) -> PathBuf {
    match raw.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => PathBuf::from(raw),
    }
}

const NOT_STOPPABLE: &str =
    "BuildMed Hub is putting the files in place; this can't be stopped halfway.";
const DISCARD_FAILED: &str =
    "BuildMed Hub couldn't delete the partial download. Press Cancel to try again.";

impl Library<OsSpawner> {
    pub fn new(
        config: Config,
        keys: Result<TesterKeys<Box<dyn KeyStore>>, StoreError>,
        settings_path: Option<PathBuf>,
        emit: Emit,
    ) -> Self {
        let checked = config.setup.as_ref().map(|s| s.launch_check.clone());
        let launcher = Launcher::new().with_checked(checked.unwrap_or_default());
        Self::with_launcher(config, keys, settings_path, launcher, emit)
    }
}

impl<P: Spawn + 'static> Library<P> {
    pub fn with_launcher(
        config: Config,
        keys: Result<TesterKeys<Box<dyn KeyStore>>, StoreError>,
        settings_path: Option<PathBuf>,
        launcher: Launcher<P>,
        emit: Emit,
    ) -> Self {
        let settings: Settings = settings_path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let limit = Arc::new(AtomicU64::new(settings.download_limit.unwrap_or(0)));
        Self {
            setup: config.setup,
            keys,
            settings_path,
            settings: Mutex::new(settings),
            limit,
            launcher,
            issuer: None,
            signed_out: AtomicU64::new(0),
            passes: None,
            licences: Mutex::default(),
            limits: Limits::default(),
            options: Options::default(),
            now: unix_now,
            avx2_fma,
            entries: Mutex::new(BTreeMap::new()),
            closing: AtomicBool::new(false),
            job_finished: Notify::new(),
            trust_lock: Mutex::new(()),
            checking: tokio::sync::Mutex::default(),
            #[cfg(test)]
            opened_elsewhere: AtomicBool::default(),
            emit,
            exited: Box::new(|| {}),
        }
    }

    /// Where launch passes come from. Without one, a product with the launch
    /// check doesn't start.
    pub fn with_issuer(mut self, issuer: Option<Arc<dyn PassIssuer>>) -> Self {
        self.issuer = issuer;
        self
    }

    /// Lets the account's licence download products that need one. Without it,
    /// everything needs a tester key.
    pub fn with_passes(mut self, passes: Option<Arc<Passes>>) -> Self {
        self.passes = passes;
        self
    }

    /// Calls `exited` each time a product has closed.
    pub fn with_exited(mut self, exited: Box<dyn Fn() + Send + Sync>) -> Self {
        self.exited = exited;
        self
    }

    #[cfg(test)]
    fn with_options(mut self, options: Options, now: fn() -> u64) -> Self {
        self.options = options;
        self.now = now;
        self
    }

    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn trust_guard(&self) -> MutexGuard<'_, ()> {
        self.trust_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn setup(&self) -> Result<&Setup, UiError> {
        self.setup
            .as_ref()
            .map_err(|message| UiError::new(ErrorKind::Unavailable, message.clone()))
    }

    fn product(&self, product: &str) -> Result<ProductId, UiError> {
        INSTALLABLE
            .contains(&product)
            .then(|| ProductId::parse(product).ok())
            .flatten()
            .ok_or_else(|| UiError::new(ErrorKind::Other, "This product can't be installed yet."))
    }

    fn auto_update(&self, product: &str) -> bool {
        let settings = self.settings();
        settings
            .auto_update
            .get(product)
            .copied()
            .or(settings.default_auto_update)
            .unwrap_or(true)
    }

    fn save_settings(&self, change: impl FnOnce(&mut Settings)) {
        let bytes = {
            let mut settings = self.settings();
            change(&mut settings);
            serde_json::to_vec_pretty(&*settings).expect("settings serialise")
        };
        if let Some(path) = &self.settings_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // A temporary file of its own, created new, so nothing is
            // written through a file or link already there.
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let temp = path.with_extension(format!("json.{}-{n}.new", std::process::id()));
            let written = std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(&temp)
                .and_then(|mut file| std::io::Write::write_all(&mut file, &bytes));
            if written.is_ok() {
                let _ = std::fs::rename(&temp, path);
            } else {
                let _ = std::fs::remove_file(&temp);
            }
        }
    }

    /// The default Library and every Library the player installed into.
    fn libraries(&self, setup: &Setup) -> Vec<PathBuf> {
        let mut libraries = vec![setup.library.clone()];
        for library in &self.settings().libraries {
            if !libraries.iter().any(|l| same_path(l, library)) {
                libraries.push(library.clone());
            }
        }
        libraries
    }

    fn machine(&self, setup: &Setup) -> Machine {
        Machine::new(&setup.state, self.libraries(setup))
    }

    fn trust(setup: &Setup) -> Trust<HubTrustStore> {
        Trust::new(setup.embedded.clone(), setup.trust.clone())
    }

    /// Where `track` is downloaded from. A tester key, if this PC has one, goes
    /// before the account's licence until tester keys are retired (#90).
    fn source(&self, setup: &Setup, track: &Track) -> Result<AnySource, UiError> {
        match &setup.source {
            SourceConfig::Folder(path) => Ok(AnySource::Folder(FolderSource::new(path))),
            SourceConfig::Worker(origin) => {
                let key = match &self.keys {
                    Ok(keys) => keys.current(),
                    Err(e) => Err(*e),
                };
                let passes = self
                    .passes
                    .as_ref()
                    .filter(|_| self.needs_licence(track.product.as_str()));
                match (key, passes) {
                    (Ok(Some(key)), _) => WorkerSource::new(origin, key),
                    (_, Some(passes)) => {
                        WorkerSource::with_passes(origin, Arc::clone(passes), track.clone())
                    }
                    (Ok(None), None) => return Err(UiError::new(ErrorKind::NoKey, NO_KEY)),
                    (Err(e), None) => return Err(UiError::new(ErrorKind::NoKey, NO_KEY).with(e)),
                }
                .map(AnySource::Worker)
                .map_err(|e| UiError::new(ErrorKind::Unavailable, OTHER).with(e))
            }
        }
    }

    fn cpu_supported(&self, product: &str) -> bool {
        !NEEDS_AVX2_FMA.contains(&product) || (self.avx2_fma)()
    }

    /// Which versions of `product` this player can install.
    fn versions(&self, product: &str) -> Versions {
        let stand_in = self
            .setup
            .as_ref()
            .is_ok_and(|s| s.development.iter().any(|p| p == product));
        let licensed = |version| {
            if !self.needs_licence(product) {
                return match version {
                    Version::Release => Availability::Available,
                    Version::Development => Availability::NotIncluded,
                };
            }
            // A build without accounts can't start such a product either.
            if self.issuer.is_none() {
                return Availability::NoLicence;
            }
            let licences = self.licences.lock().unwrap_or_else(|e| e.into_inner());
            let now = (self.now)() as i64;
            Availability::licensed(licences.as_deref(), product, version, now)
        };
        Versions {
            release: if RELEASED.contains(&product) {
                licensed(Version::Release)
            } else {
                Availability::NotYet
            },
            development: if stand_in {
                Availability::Available
            } else {
                licensed(Version::Development)
            },
        }
    }

    /// The products that start only with a licence are those that need one
    /// to be installed.
    fn needs_licence(&self, product: &str) -> bool {
        ProductId::parse(product).is_ok_and(|id| self.launcher.is_checked(&id))
    }

    pub fn licensed_products(&self) -> Vec<String> {
        INSTALLABLE
            .iter()
            .filter(|p| self.needs_licence(p))
            .map(|p| (*p).to_owned())
            .collect()
    }

    /// The account has just signed out. Its download passes are forgotten.
    pub fn signed_out(&self) {
        self.signed_out.fetch_add(1, Ordering::SeqCst);
        if let Some(passes) = &self.passes {
            passes.clear();
        }
    }

    /// Takes over what the account's licences are now, `None` if not known.
    pub fn set_licences(&self, licences: Option<Vec<Licence>>) {
        *self.licences.lock().unwrap_or_else(|e| e.into_inner()) = licences;
        self.recheck_refusals();
    }

    /// An account has just signed in. Its licences may take a while, or can't
    /// be read now.
    pub fn signed_in(&self) {
        self.recheck_refusals();
    }

    fn recheck_refusals(&self) {
        let mut entries = self.entries();
        for (product, entry) in entries.iter_mut() {
            self.forget_refusal(product, entry);
        }
        for product in entries.keys() {
            self.emit(product, &entries);
        }
    }

    /// To be called when an operation that began after `signed_out` sign-outs
    /// has set the state. If that was for another account, a failure stays only
    /// if it holds for this one.
    fn settle_failure(&self, product: &str, entry: &mut Entry, signed_out: Option<u64>) {
        if signed_out != Some(self.signed_out.load(Ordering::SeqCst)) {
            self.forget_refusal(product, entry);
        }
    }

    /// Takes back a failure that is about the licences or the sign-in, unless
    /// it holds for those of now.
    fn forget_refusal(&self, product: &str, entry: &mut Entry) {
        let Some(ProductState::Failed { error, .. }) = &entry.state else {
            return;
        };
        let holds = match error.kind {
            ErrorKind::SignIn => !self.issuer.as_ref().is_some_and(|i| i.signed_in()),
            ErrorKind::Licence | ErrorKind::NotIncluded | ErrorKind::LicenceCheck => {
                let stopped = entry.partial.as_ref().map(|p| p.version);
                let version = stopped.unwrap_or_else(|| self.version_of(product, Some(entry)));
                let refused = self.check_version(product, version).err();
                refused.is_some_and(|now| now.kind == error.kind)
            }
            _ => true,
        };
        if !holds {
            let state = match &entry.installed {
                Some(library) => ProductState::Installed {
                    folder: display(&library.join(product)),
                    repaired: false,
                },
                None => ProductState::NotInstalled,
            };
            entry.state = Some(Self::with_stopped(entry, state));
        }
    }

    /// Refuses what this player or this PC can't have, whatever the webview sent.
    fn check_version(&self, product: &str, version: Version) -> Result<(), UiError> {
        if !self.cpu_supported(product) {
            return Err(UiError::new(ErrorKind::Unavailable, CPU_UNSUPPORTED));
        }
        match self.versions(product).get(version) {
            Availability::Available => Ok(()),
            Availability::NotYet => Err(UiError::new(ErrorKind::Unavailable, NOT_YET)),
            Availability::NotIncluded => Err(UiError::new(ErrorKind::NotIncluded, NOT_INCLUDED)),
            Availability::NoLicence => Err(UiError::new(ErrorKind::Licence, NO_LICENCE)),
            Availability::Unchecked => Err(UiError::new(ErrorKind::LicenceCheck, NOT_CHECKED)),
        }
    }

    /// The version `product` is on: the installed build's, else the one last
    /// installed here, else the default.
    fn current_version(&self, product: &str) -> Version {
        self.version_of(product, self.entries().get(product))
    }

    fn version_of(&self, product: &str, entry: Option<&Entry>) -> Version {
        entry
            .and_then(|e| e.installed_version.as_ref().map(|i| i.version))
            .or_else(|| self.settings().versions.get(product).copied())
            .unwrap_or_else(|| self.versions(product).default_version())
    }

    /// The version of the active build in `library`, from its own record.
    /// For display and for choosing a track: nothing is trusted because of it.
    fn read_installed_version(
        &self,
        setup: &Setup,
        library: &Path,
        product: &ProductId,
    ) -> Option<InstalledVersion> {
        let record = installed_record(&self.machine(setup), library, product)?;
        Some(InstalledVersion {
            version: Version::of(record.channel())?,
            label: record.version().to_owned(),
        })
    }

    fn track(product: &ProductId, version: Version) -> Result<Track, UiError> {
        let (os, arch) = this_platform().ok_or_else(|| {
            UiError::new(
                ErrorKind::Unavailable,
                "Products don't run on this computer yet.",
            )
        })?;
        Ok(Track {
            product: product.clone(),
            channel: version.channel(),
            os,
            arch,
        })
    }

    /// Fetches and accepts `track`'s release, checking it is the release
    /// asked for. If the evidence can't all be fetched, the roots that were
    /// are still learnt, so a revocation they carry isn't lost (ADR 0005).
    async fn release(
        &self,
        setup: &Setup,
        source: &AnySource,
        track: &Track,
        options: &Options,
    ) -> Result<AcceptedRelease, Failure> {
        let evidence = match download::fetch_evidence(source, track, options).await {
            Ok(evidence) => evidence,
            Err(e) => {
                self.learn_roots(setup, &e.roots);
                return Err(e.error.into());
            }
        };
        {
            let _trust = self.trust_guard();
            Self::trust(setup).accept(track, &evidence, (self.now)())
        }
        .map_err(|e| trust_error(&e).into())
    }

    fn learn_roots(&self, setup: &Setup, roots: &[Signed]) {
        if !roots.is_empty() {
            let _trust = self.trust_guard();
            let _ = Self::trust(setup).learn_roots(roots);
        }
    }

    fn emit(&self, product: &str, entries: &BTreeMap<String, Entry>) {
        if let Some(view) = self.view(product, entries) {
            (self.emit)(&view);
        }
    }

    fn view(&self, product: &str, entries: &BTreeMap<String, Entry>) -> Option<ProductView> {
        let entry = entries.get(product)?;
        Some(ProductView {
            product: product.to_owned(),
            state: entry.state.clone()?,
            auto_update: self.auto_update(product),
            update: entry.update.as_ref().map(|u| u.label.clone()),
            versions: self.versions(product),
            installed: entry.installed_version.clone(),
            target: entry
                .job
                .as_ref()
                .map(|j| j.version)
                .or_else(|| entry.partial.as_ref().map(|p| p.version)),
            cpu_supported: self.cpu_supported(product),
        })
    }

    /// The Library holding `product`'s active build, from the Hub index, if any.
    fn find_installed(
        &self,
        setup: &Setup,
        product: &ProductId,
    ) -> Result<Option<PathBuf>, UiError> {
        let machine = self.machine(setup);
        let loaded = machine.index().map_err(|e| install_error(&e))?;
        let Some(entry) = loaded.index.product(product) else {
            return Ok(None);
        };
        // The index is user-writable: its path is only a hint, which the
        // engine opens from the volume root (refusing links) to read the receipt.
        let library = plain_text(&entry.library);
        match machine.receipt(&library, product) {
            Ok(Some(_)) => Ok(Some(library)),
            Ok(None) => Ok(None),
            Err(e) => Err(install_error(&e)),
        }
    }

    /// Every installable product's state, read from disk unless an
    /// operation is running.
    pub fn products(&self) -> Vec<ProductView> {
        INSTALLABLE
            .iter()
            .filter_map(|product| {
                self.refresh(product, false);
                self.view(product, &self.entries())
            })
            .collect()
    }

    /// Whether `refresh` must leave this entry's state as it is.
    fn busy(entry: &Entry, force: bool) -> bool {
        entry.job.is_some()
            || entry.launching
            || entry.discarding
            || entry.uninstalling
            || matches!(
                entry.state,
                Some(ProductState::Running { .. } | ProductState::Paused { .. })
            )
            || (!force && matches!(entry.state, Some(ProductState::Failed { .. })))
    }

    /// `state`, unless a stopped download is kept: then that is what shows.
    fn with_stopped(entry: &Entry, state: ProductState) -> ProductState {
        let Some(partial) = &entry.partial else {
            return state;
        };
        let folder = match state {
            ProductState::Installed { folder, .. } => Some(folder),
            ProductState::NotInstalled => None,
            other => return other,
        };
        let (done_bytes, total_bytes) = entry.progress.unwrap_or((0, 0));
        ProductState::Paused {
            version: partial.version,
            folder,
            done_bytes,
            total_bytes,
            resume_at: partial.resume_at,
            repair: partial.kind == JobKind::Repair,
        }
    }

    /// Notes a staging folder the running job may leave behind.
    fn note_staging(&self, product: &str, generation: u64, place: Place) {
        if let Some(job) = self
            .entries()
            .get_mut(product)
            .and_then(|e| e.job.as_mut())
            .filter(|j| j.generation == generation)
        {
            job.release = Some(place.1);
            if !job.places.contains(&place) {
                job.places.push(place);
            }
        }
    }

    /// Its files are in place: nothing is left there to discard.
    fn forget_staging(&self, product: &str, generation: u64, place: &Place) {
        if let Some(job) = self
            .entries()
            .get_mut(product)
            .and_then(|e| e.job.as_mut())
            .filter(|j| j.generation == generation)
        {
            job.places.retain(|p| p != place);
        }
    }

    /// Re-reads `product`'s state from disk. A running install or launch, a
    /// pause, or (unless `force`) a failure stays as it is.
    fn refresh(&self, product: &str, force: bool) {
        if self
            .entries()
            .get(product)
            .is_some_and(|e| Self::busy(e, force))
        {
            return;
        }
        let (state, installed) = match self.setup() {
            Err(e) => (ProductState::Unavailable { message: e.message }, None),
            Ok(setup) => match self.product(product).and_then(|id| {
                let library = self.find_installed(setup, &id)?;
                Ok(library.map(|l| (self.read_installed_version(setup, &l, &id), l)))
            }) {
                Ok(Some((version, library))) => {
                    let folder = display(&library.join(product));
                    (
                        ProductState::Installed {
                            folder,
                            repaired: false,
                        },
                        Some((library, version)),
                    )
                }
                Ok(None) => (ProductState::NotInstalled, None),
                Err(error) => (
                    ProductState::Failed {
                        error,
                        folder: None,
                        partial: None,
                    },
                    None,
                ),
            },
        };
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        // Something may have started while the disk was read.
        if Self::busy(entry, force) {
            return;
        }
        // Reading the disk again doesn't undo "repaired": it lasts until
        // the product's state really changes (#117).
        let state = match (state, &entry.state) {
            (
                ProductState::Installed { folder, .. },
                Some(ProductState::Installed {
                    folder: was,
                    repaired: true,
                }),
            ) if folder == *was => ProductState::Installed {
                folder,
                repaired: true,
            },
            (state, _) => state,
        };
        let state = Self::with_stopped(entry, state);
        let (installed, version) = installed.unzip();
        let version = version.flatten();
        let changed = entry.installed_version != version;
        if changed {
            entry.update = None;
        }
        entry.installed = installed;
        entry.installed_version = version;
        if changed || entry.state.as_ref() != Some(&state) {
            entry.state = Some(state);
            self.emit(product, &entries);
        }
    }

    // ---- Install to ----

    /// The "Install to" dialog's figures for `product` in `library` (if
    /// `None`, the Library it is in, else the default one). Nothing is kept: Install checks the
    /// release again against the trust state of that moment.
    pub async fn offer(
        &self,
        product: &str,
        version: Option<Version>,
        library: Option<String>,
    ) -> Result<InstallOffer, UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let version = version.unwrap_or_else(|| self.current_version(product));
        self.check_version(product, version)?;
        let installed = self
            .entries()
            .get(product)
            .and_then(|e| e.installed.clone());
        let library = match library {
            // Switching version stays where the product is.
            None => installed.unwrap_or_else(|| self.default_library(&setup)),
            Some(raw) => check_library(&raw, &setup, &self.libraries(&setup))?,
        };
        let free_bytes = probe_library(&library)?;
        let track = Self::track(&id, version)?;
        let source = self.source(&setup, &track)?;
        let failure = |f: Failure| match f {
            Failure::Download(e) => download_error(&e),
            Failure::Ui(e) => e,
        };
        let accepted = self
            .release(&setup, &source, &track, &self.options)
            .await
            .map_err(failure)?;
        let (descriptor, _) = download::fetch_descriptor(&source, &accepted, &self.options)
            .await
            .map_err(|e| download_error(&e))?;
        let reuse = self.machine(&setup).reusable(&library, &id);
        let download_bytes = download::download_size(&descriptor, reuse.as_ref());
        let installed_bytes = descriptor.total_length();
        // Staging holds the download, then activation moves or links it into
        // place, and the engine keeps a reserve free.
        let needed = installed_bytes
            .saturating_add(download_bytes.min(installed_bytes))
            .saturating_add(SPACE_RESERVE);
        Ok(InstallOffer {
            product: product.to_owned(),
            version: accepted.record().version().to_owned(),
            library: display(&library),
            folder: display(&library.join(product)),
            download_bytes,
            installed_bytes,
            free_bytes,
            enough_space: free_bytes.is_none_or(|free| free >= needed),
            auto_update: self.auto_update(product),
        })
    }

    // ---- Install, pause, resume, cancel ----

    /// Only the first close request should exit the app. Stop taking work
    /// under the same lock as claim and discard, including quota resumes.
    /// Pause keeps staging. An activation or an explicit Cancel runs to
    /// completion. A product that is still being started isn't any more.
    pub async fn shutdown(&self) -> bool {
        {
            let mut entries = self.entries();
            if self.closing.swap(true, Ordering::Relaxed) {
                return false;
            }
            for entry in entries.values_mut() {
                if let Some(job) = &mut entry.job {
                    let _ = job.request_stop(Stop::Pause);
                }
                if let Some(start) = &entry.start_cancel {
                    start.cancel();
                }
            }
        }
        // notify_one retains a permit if a job ends between the check and await.
        loop {
            let (working, ending) = {
                let entries = self.entries();
                // A start can still run its product until it has ended, however
                // long Windows makes it wait for that.
                let busy = |e: &Entry| {
                    e.job.is_some()
                        || (e.launching && !e.ending)
                        || e.discarding
                        || e.clearing
                        || e.uninstalling
                };
                (
                    entries.values().any(busy),
                    entries.values().any(|e| e.ending),
                )
            };
            let changed = self.job_finished.notified();
            if working {
                changed.await;
            } else if !ending || tokio::time::timeout(LAST_ENDING, changed).await.is_err() {
                break;
            }
        }
        true
    }

    /// Checks an install can start and claims it. Run [`Library::run_install`]
    /// with what it returns. `version` and `library` are `None` to resume
    /// where a stopped download was; otherwise they default to the version
    /// and Library the product is in, then to the player's defaults.
    pub fn start_install(
        &self,
        product: &str,
        version: Option<Version>,
        library: Option<String>,
        auto_update: Option<bool>,
    ) -> Result<(PathBuf, u64), UiError> {
        let setup = self.setup()?;
        self.product(product)?;
        let typed = match library {
            None => None,
            Some(raw) => Some(check_library(&raw, setup, &self.libraries(setup))?),
        };
        let claimed = self.claim(product, version, typed, JobKind::Install, Start::Player)?;
        if let Some(choice) = auto_update {
            self.save_settings(|s| {
                s.auto_update.insert(product.to_owned(), choice);
            });
        }
        Ok(claimed)
    }

    /// Claims the product for an install or repair run, all under one lock.
    fn claim(
        &self,
        product: &str,
        version: Option<Version>,
        library: Option<PathBuf>,
        kind: JobKind,
        start: Start,
    ) -> Result<(PathBuf, u64), UiError> {
        let setup = self.setup()?;
        let current = self.current_version(product);
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        if self.is_closing()
            || entry.job.is_some()
            || entry.launching
            || entry.discarding
            || entry.uninstalling
        {
            return Err(UiError::new(ErrorKind::Busy, BUSY));
        }
        if matches!(entry.state, Some(ProductState::Running { .. })) {
            return Err(UiError::new(ErrorKind::InUse, IN_USE));
        }
        let still = match start {
            Start::Player => true,
            Start::Quota(generation) => Self::waits_for_quota(entry, generation),
            Start::AfterPlay => entry.partial.as_ref().is_some_and(|p| p.for_play),
            Start::Update => entry.takes_update(version) && self.auto_update(product),
        };
        if !still {
            return Err(UiError::new(ErrorKind::Busy, BUSY));
        }
        // Resume continues what was stopped. A repair is of the installed
        // version, whatever else was being downloaded.
        let version = version
            .or_else(|| {
                let stopped = entry.partial.as_ref()?;
                (kind == JobKind::Install || stopped.kind == kind).then_some(stopped.version)
            })
            .unwrap_or(current);
        // Taking it over would lose track of its files, or drop a repair the
        // installed build still needs: an install leaves that build as it is.
        if entry.partial.as_ref().is_some_and(|p| {
            p.version != version || (p.kind == JobKind::Repair && kind == JobKind::Install)
        }) {
            return Err(UiError::new(ErrorKind::Busy, STOPPED_FIRST));
        }
        if kind == JobKind::Install {
            self.check_version(product, version)?;
            // A second copy would leave the first one behind, unlisted.
            if let (Some(asked), Some(installed)) = (&library, &entry.installed)
                && !same_path(asked, installed)
            {
                return Err(UiError::new(ErrorKind::Folder, ALREADY_INSTALLED));
            }
        }
        let partial = entry.partial.take();
        let library = library
            .or_else(|| partial.as_ref().map(|p| p.library.clone()))
            .or_else(|| entry.installed.clone())
            .unwrap_or_else(|| self.default_library(setup));
        entry.generation += 1;
        let generation = entry.generation;
        entry.job = Some(Job {
            kind,
            version,
            generation,
            signed_out: self.signed_out.load(Ordering::SeqCst),
            cancel: Cancel::default(),
            stop: Stop::None,
            activating: false,
            // What it left in another Library goes once this run is done.
            resumed: partial.is_some(),
            release: partial.as_ref().and_then(|p| p.release),
            places: partial.map(|p| p.places).unwrap_or_default(),
            quiet: start == Start::Update,
        });
        if entry.progress.is_some() && !matches!(entry.state, Some(ProductState::Paused { .. })) {
            entry.progress = None;
        }
        entry.state = Some(ProductState::Preparing {
            repair: kind == JobKind::Repair,
        });
        self.emit(product, &entries);
        Ok((library, generation))
    }

    /// Runs the install claimed as `generation` to its end: installed,
    /// paused, cancelled or failed.
    pub async fn run_install(self: Arc<Self>, product: String, library: PathBuf, generation: u64) {
        let result = self.install(&product, &library, generation).await;
        self.finish_job(product, library, generation, JobKind::Install, result)
            .await;
    }

    async fn finish_job(
        self: Arc<Self>,
        product: String,
        library: PathBuf,
        generation: u64,
        kind: JobKind,
        result: Result<String, Failure>,
    ) {
        let (stop, version, places, release, quiet, resumed, previous) = {
            let entries = self.entries();
            let entry = entries.get(&product);
            let job = entry
                .and_then(|e| e.job.as_ref())
                .filter(|j| j.generation == generation);
            (
                job.map_or(Stop::None, |j| j.stop),
                job.map(|j| j.version),
                job.map(|j| j.places.clone()).unwrap_or_default(),
                job.and_then(|j| j.release),
                job.is_some_and(|j| j.quiet),
                job.is_some_and(|j| j.resumed),
                entry.and_then(|e| e.installed.clone()),
            )
        };
        let version = version.unwrap_or_else(|| self.current_version(&product));
        let previous_folder = previous.as_ref().map(|l| display(&l.join(&product)));
        let progress = self.entries().get(&product).and_then(|e| e.progress);
        let (done_bytes, total_bytes) = progress.unwrap_or((0, 0));
        // A stopped run keeps its Library even before any staging exists,
        // so Resume (manual or the quota timer) goes back to the player's choice.
        let stopped = Partial {
            kind,
            library: library.clone(),
            version,
            places: places.clone(),
            release,
            resume_at: None,
            for_play: stop == Stop::Yield && !quiet,
        };
        let partial = (resumed || !places.is_empty()).then(|| stopped.clone());
        let left = partial.as_ref().map(|p| p.kind);
        let mut installed = None;
        let mut quota_at = None;
        let (state, keep) = match result {
            Ok(folder) => {
                installed = Some(library.clone());
                // An older download this run replaced. If it can't be deleted
                // now (its drive is gone, say), there is nothing to resume.
                let _ = self.discard(&product, &places).await;
                (
                    ProductState::Installed {
                        folder,
                        repaired: kind == JobKind::Repair,
                    },
                    None,
                )
            }
            Err(_) if stop == Stop::Cancel => match self.discard(&product, &places).await {
                Ok(()) => (
                    match previous_folder {
                        Some(folder) => ProductState::Installed {
                            folder,
                            repaired: false,
                        },
                        None => ProductState::NotInstalled,
                    },
                    None,
                ),
                Err(error) => (
                    ProductState::Failed {
                        error,
                        folder: previous_folder,
                        partial: left,
                    },
                    partial,
                ),
            },
            Err(Failure::Download(DownloadError::Cancelled))
                if stop == Stop::Pause || (stop == Stop::Yield && !quiet) =>
            {
                (
                    ProductState::Paused {
                        version,
                        folder: previous_folder,
                        done_bytes,
                        total_bytes,
                        resume_at: None,
                        repair: kind == JobKind::Repair,
                    },
                    Some(stopped),
                )
            }
            // What arrived stays in staging for the next check.
            Err(_) if quiet && let Some(folder) = &previous_folder => (
                ProductState::Installed {
                    folder: folder.clone(),
                    repaired: false,
                },
                None,
            ),
            Err(Failure::Download(DownloadError::DailyQuota { resume_at })) => {
                quota_at = Some(resume_at);
                (
                    ProductState::Paused {
                        version,
                        folder: previous_folder,
                        done_bytes,
                        total_bytes,
                        resume_at: Some(resume_at),
                        repair: kind == JobKind::Repair,
                    },
                    Some(Partial {
                        resume_at: Some(resume_at),
                        ..stopped
                    }),
                )
            }
            Err(failure) => (
                ProductState::Failed {
                    error: match failure {
                        Failure::Download(e) => download_error(&e),
                        Failure::Ui(e) => e,
                    },
                    folder: previous_folder,
                    partial: left,
                },
                partial,
            ),
        };
        let mut installed_version = None;
        if installed.is_some() {
            installed_version = self
                .setup()
                .ok()
                .zip(self.product(&product).ok())
                .and_then(|(setup, id)| self.read_installed_version(setup, &library, &id));
            let now = installed_version.as_ref().map_or(version, |i| i.version);
            self.save_settings(|s| {
                s.versions.insert(product.clone(), now);
                if !s.libraries.iter().any(|l| same_path(l, &library)) {
                    s.libraries.push(library.clone());
                }
            });
        }
        // Publish the outcome only if this run still owns the product.
        {
            let mut entries = self.entries();
            let entry = entries.entry(product.clone()).or_default();
            if entry
                .job
                .as_ref()
                .is_none_or(|j| j.generation != generation)
            {
                return;
            }
            let signed_out = entry.job.take().map(|j| j.signed_out);
            self.job_finished.notify_one();
            entry.partial = keep;
            if entry.partial.is_none() {
                entry.progress = None;
            }
            if let Some(library) = installed {
                // A repair of the same build leaves its update waiting.
                if kind == JobKind::Install || entry.installed_version != installed_version {
                    entry.update = None;
                }
                if kind == JobKind::Install {
                    entry.skipped = None;
                }
                entry.installed = Some(library);
                entry.installed_version = installed_version;
            } else if stop == Stop::Cancel {
                entry.cancelled(kind, version, release);
            }
            entry.state = Some(state);
            self.settle_failure(&product, entry, signed_out);
            self.emit(&product, &entries);
        }
        if let Some(resume_at) = quota_at {
            self.resume_later(product, generation, kind, resume_at);
        }
    }

    async fn install(
        &self,
        product: &str,
        library: &Path,
        generation: u64,
    ) -> Result<String, Failure> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let (cancel, version, quiet) = {
            let entries = self.entries();
            entries
                .get(product)
                .and_then(|e| e.job.as_ref())
                .filter(|j| j.generation == generation)
                .map(|j| (j.cancel.clone(), j.version, j.quiet))
                .ok_or(DownloadError::Cancelled)?
        };
        let mut options = Options {
            cancel,
            ..self.options.clone()
        };
        let track = Self::track(&id, version)?;
        let source = self.source(&setup, &track)?;
        // Checked again here, against the trust state of this moment.
        let accepted = self.release(&setup, &source, &track, &options).await?;
        let digest = accepted.record().descriptor().blake3();
        // Before staging is noted: a folder that can't be used holds nothing
        // to resume, so the player can choose another one.
        if !same_path(library, &setup.library) {
            create_library(library)?;
        }
        self.note_staging(product, generation, (library.to_owned(), digest));
        if options.cancel.is_cancelled() {
            return Err(DownloadError::Cancelled.into());
        }

        self.cleared(product).await;
        let machine = self.machine(&setup);
        let lock = machine.lock(&id).map_err(|e| Failure::from(&e))?;
        // Read under the lock: another Windows user may have changed it.
        if Self::newer_installed(&machine, library, &id, &accepted).is_some() {
            return Ok(display(&library.join(product)));
        }
        let installed = installed_record(&machine, library, &id);
        let same = installed.filter(|i| i.channel() == accepted.record().channel());
        // An update is of the version that is installed, never a switch.
        if quiet && same.is_none() {
            return Err(DownloadError::Cancelled.into());
        }
        // Unknown counts as another version: the active build's record may be
        // the thing that is damaged.
        let replace = same.is_none();
        // It would only have to wait for that afterwards. An update that
        // started by itself also waits if it can't be told.
        let open = self.in_use(&setup, library, &id).await;
        if open.unwrap_or(quiet) {
            return Err(UiError::new(ErrorKind::InUse, IN_USE).into());
        }
        let staging = machine
            .prepare_staging(&lock, library)
            .map_err(|e| Failure::from(&e))?;
        options.reuse = machine.reusable(library, &id);

        let (tx, mut rx) = mpsc::channel(16);
        let staged = {
            let forward = async {
                while let Some(event) = rx.recv().await {
                    self.on_event(product, generation, event);
                }
            };
            let source = Arc::new(Throttled::new(source, self.limit.clone()));
            let stage = download::stage(source, &accepted, &staging, &options, Some(tx));
            let (staged, ()) = tokio::join!(stage, forward);
            staged?
        };
        // It holds the installed build open, which activation replaces.
        options.reuse = None;
        let open = self.in_use(&setup, library, &id).await;
        if open.unwrap_or(quiet) {
            return Err(UiError::new(ErrorKind::InUse, IN_USE).into());
        }

        // A Pause or Cancel that arrived while the files were checked wins, and
        // so does a licence that ended; otherwise activation begins and can no
        // longer be stopped.
        {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            let (done, total) = entry.progress.unwrap_or((0, 0));
            let Some(job) = entry.job.as_mut().filter(|j| j.generation == generation) else {
                return Err(DownloadError::Cancelled.into());
            };
            if job.stop != Stop::None {
                return Err(DownloadError::Cancelled.into());
            }
            self.check_version(product, version)?;
            job.activating = true;
            entry.state = Some(ProductState::Installing {
                step: Step::Installing,
                done_bytes: done.max(total),
                total_bytes: total,
                downloaded_bytes: 0,
            });
            self.emit(product, &entries);
        }
        let running = self.launcher.running().builds(&lock);
        let library_owned = library.to_owned();
        let activated = tokio::task::spawn_blocking(move || {
            // Both versions may be the same build, once a Development build is
            // released as it is. The build must then carry the new version's
            // record, so it is put in place again rather than left as active.
            // Nothing was installed, or its version can't be read: the same.
            let result = if replace {
                machine.reactivate(&lock, &library_owned, &staged, &accepted, &running)
            } else {
                machine.activate(&lock, &library_owned, &staged, &accepted, &running)
            };
            drop(lock);
            result
        })
        .await
        .map_err(|e| UiError::new(ErrorKind::Other, OTHER).with(e))?;
        match activated {
            Ok(_) => {
                // Activation removed the staging folder; nothing is left to discard.
                self.forget_staging(product, generation, &(library.to_owned(), digest));
                Ok(display(&library.join(product)))
            }
            // The staging folder is still there; `finish_job` discards it.
            Err(InstallError::AlreadyActive) => Ok(display(&library.join(product))),
            Err(e) => Err((&e).into()),
        }
    }

    /// Whether the installed build is open somewhere: this hub may have been
    /// restarted while the product ran, or another user may be in it. `None` if
    /// that can't be told, as when the installed build is damaged.
    async fn in_use(&self, setup: &Setup, library: &Path, id: &ProductId) -> Option<bool> {
        let machine = self.machine(setup);
        let (library, id) = (library.to_owned(), id.clone());
        #[cfg(test)]
        if self.opened_elsewhere.load(Ordering::Relaxed) {
            return Some(true);
        }
        let in_use = tokio::task::spawn_blocking(move || {
            let Some(receipt) = machine.receipt(&library, &id)? else {
                return Ok(false);
            };
            machine.build_in_use(&library, &id, receipt.build(), &[])
        });
        in_use.await.ok()?.ok()
    }

    /// Waits until no check is clearing out `product`'s old downloads, which
    /// holds the product's lock for a moment.
    async fn cleared(&self, product: &str) {
        while self.entries().get(product).is_some_and(|e| e.clearing) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn on_event(&self, product: &str, generation: u64, event: Event) {
        match event {
            Event::Progress(Progress {
                phase,
                done_bytes,
                total_bytes,
                downloaded_bytes,
            }) => {
                let step = match phase {
                    Phase::Checking => Step::Checking,
                    Phase::Downloading => Step::Downloading,
                    Phase::Finishing | Phase::Done => Step::Finishing,
                };
                let mut entries = self.entries();
                let entry = entries.entry(product.to_owned()).or_default();
                // A pause or cancel already asked for wins over late progress.
                let Some(job) = entry.job.as_ref().filter(|j| {
                    j.generation == generation && j.stop == Stop::None && !j.activating
                }) else {
                    return;
                };
                let kind = job.kind;
                entry.progress = Some((done_bytes, total_bytes));
                entry.state = Some(match kind {
                    JobKind::Install => ProductState::Installing {
                        step,
                        done_bytes,
                        total_bytes,
                        downloaded_bytes,
                    },
                    JobKind::Repair => ProductState::Repairing {
                        step,
                        done_bytes,
                        total_bytes,
                        downloaded_bytes,
                    },
                });
                self.emit(product, &entries);
            }
            // The engine also returns `DailyQuota`, which `run_install` handles.
            Event::Paused { .. } => {}
        }
    }

    /// Asks the running job to stop. `Ok(false)` if there is none.
    fn stop(&self, product: &str, stop: Stop) -> Result<bool, UiError> {
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        let Some(job) = entry.job.as_mut() else {
            return Ok(false);
        };
        job.request_stop(stop)?;
        if job.stop == Stop::Pause {
            let repair = job.kind == JobKind::Repair;
            let version = job.version;
            let (done_bytes, total_bytes) = entry.progress.unwrap_or((0, 0));
            entry.state = Some(ProductState::Paused {
                version,
                folder: entry.installed.as_ref().map(|l| display(&l.join(product))),
                done_bytes,
                total_bytes,
                resume_at: None,
                repair,
            });
            self.emit(product, &entries);
        }
        Ok(true)
    }

    /// Pauses `product`'s download; staging keeps what arrived.
    pub fn pause(&self, product: &str) -> Result<(), UiError> {
        self.product(product)?;
        self.stop(product, Stop::Pause).map(|_| ())
    }

    /// Cancels `product`'s download, or discards a stopped one. When a
    /// download is running, [`Library::run_install`] discards it as it ends.
    pub async fn cancel(&self, product: &str) -> Result<(), UiError> {
        self.product(product)?;
        if self.stop(product, Stop::Cancel)? {
            return Ok(());
        }
        let partial = {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            let stopped = entry.partial.is_some()
                || matches!(
                    entry.state,
                    Some(
                        ProductState::Paused { .. }
                            | ProductState::Failed {
                                partial: Some(_),
                                ..
                            }
                    )
                );
            let playing =
                entry.launching || matches!(entry.state, Some(ProductState::Running { .. }));
            if self.is_closing() || !stopped || playing || entry.uninstalling || entry.discarding {
                return Ok(());
            }
            // Bumping the generation stops a pending quota timer; nothing
            // else may start until the discard is done.
            entry.generation += 1;
            entry.discarding = true;
            entry.progress = None;
            let partial = entry.partial.take();
            if let Some(p) = &partial {
                entry.cancelled(p.kind, p.version, p.release);
            }
            partial
        };
        let result = match &partial {
            Some(p) => self.discard(product, &p.places).await,
            None => Ok(()),
        };
        {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            entry.discarding = false;
            self.job_finished.notify_one();
            if let Err(error) = &result {
                let left = partial.as_ref().map(|p| p.kind);
                entry.partial = partial;
                let folder = entry.installed.as_ref().map(|l| display(&l.join(product)));
                entry.state = Some(ProductState::Failed {
                    error: error.clone(),
                    folder,
                    partial: left,
                });
                self.emit(product, &entries);
            } else {
                entry.state = None;
            }
        }
        if result.is_ok() {
            self.refresh(product, true);
        }
        result
    }

    /// Discards these staging folders under the product's lock, through the
    /// `Fs` seam.
    async fn discard(&self, product: &str, places: &[Place]) -> Result<(), UiError> {
        if places.is_empty() {
            return Ok(());
        }
        let setup = self.setup()?;
        let id = self.product(product)?;
        self.cleared(product).await;
        let machine = self.machine(setup);
        let places = places.to_vec();
        tokio::task::spawn_blocking(move || {
            let lock = machine.lock(&id)?;
            places
                .iter()
                .try_for_each(|(library, digest)| machine.discard_staging(&lock, library, *digest))
        })
        .await
        .map_err(|e| UiError::new(ErrorKind::Other, DISCARD_FAILED).with(e))?
        .map_err(|e| UiError::new(ErrorKind::Other, DISCARD_FAILED).with(e))
    }

    /// Whether the download `generation` stopped still waits for the quota:
    /// not cancelled, and not resumed by the player.
    fn waits_for_quota(entry: &Entry, generation: u64) -> bool {
        entry.generation == generation
            && entry
                .partial
                .as_ref()
                .is_some_and(|p| p.resume_at.is_some())
    }

    /// It won't go on by itself after all, so it no longer says that it will.
    fn stop_waiting(&self, product: &str, generation: u64) {
        let mut entries = self.entries();
        let Some(entry) = entries
            .get_mut(product)
            .filter(|e| Self::waits_for_quota(e, generation))
        else {
            return;
        };
        if let Some(partial) = &mut entry.partial {
            partial.resume_at = None;
        }
        if let Some(ProductState::Paused { resume_at, .. }) = &mut entry.state {
            *resume_at = None;
        }
        self.emit(product, &entries);
    }

    /// Resumes a download the quota paused once `resume_at` passes, unless
    /// the player resumed, cancelled or restarted it first. It checks the
    /// wall clock every few minutes, so a PC that slept still resumes on time.
    /// If the player is in the product just then, it goes on once they close it.
    fn resume_later(
        self: Arc<Self>,
        product: String,
        generation: u64,
        kind: JobKind,
        resume_at: u64,
    ) {
        const CHECK_EVERY: u64 = 300;
        tauri::async_runtime::spawn(async move {
            loop {
                let now = (self.now)();
                let wait = if now < resume_at {
                    (resume_at - now).min(CHECK_EVERY)
                } else {
                    match self.claim(&product, None, None, kind, Start::Quota(generation)) {
                        Ok((library, run)) => {
                            match kind {
                                JobKind::Install => self.run_install(product, library, run).await,
                                JobKind::Repair => self.run_repair(product, library, run).await,
                            }
                            return;
                        }
                        Err(e)
                            if matches!(
                                e.kind,
                                ErrorKind::InUse | ErrorKind::Busy | ErrorKind::LicenceCheck
                            ) =>
                        {
                            CHECK_EVERY
                        }
                        Err(_) => return self.stop_waiting(&product, generation),
                    }
                };
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let waiting = self
                    .entries()
                    .get(&product)
                    .is_some_and(|e| Self::waits_for_quota(e, generation));
                if !waiting {
                    return;
                }
            }
        });
    }

    // ---- Repair (#21) ----

    /// Finds the Library holding `product` even if its receipt was damaged
    /// (for Repair, which can reinstall when `.hub\` or `receipt.json` is
    /// broken).
    fn locate_installed(
        &self,
        setup: &Setup,
        product: &str,
        id: &ProductId,
    ) -> Result<PathBuf, UiError> {
        if let Some(lib) = self
            .entries()
            .get(product)
            .and_then(|e| e.installed.clone())
        {
            return Ok(lib);
        }
        let machine = self.machine(setup);
        if let Ok(loaded) = machine.index()
            && let Some(entry) = loaded.index.product(id)
        {
            return Ok(plain_text(&entry.library));
        }
        // Fallback: look for a product folder in any known Library.
        for lib in self.libraries(setup) {
            if let Ok(dir) = OsFs.open_path(&lib)
                && OsFs.open_dir(&dir, id.as_str()).is_ok()
            {
                return Ok(lib);
            }
        }
        Err(UiError::new(
            ErrorKind::Other,
            "This product isn't installed.",
        ))
    }

    /// Checks a repair can start and claims the product. Run
    /// [`Library::run_repair`] with what it returns.
    pub fn start_repair(&self, product: &str) -> Result<(PathBuf, u64), UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let library = self.locate_installed(&setup, product, &id)?;
        let claimed = self.claim(
            product,
            None,
            Some(library.clone()),
            JobKind::Repair,
            Start::Player,
        )?;
        // Remember the installed folder so a cancelled or failed repair keeps
        // pointing at the product folder.
        if let Some(entry) = self.entries().get_mut(product) {
            entry.installed.get_or_insert(library);
        }
        Ok(claimed)
    }

    /// Runs the repair claimed as `generation` to its end: installed, paused,
    /// cancelled or failed.
    pub async fn run_repair(self: Arc<Self>, product: String, library: PathBuf, generation: u64) {
        let result = self.repair(&product, &library, generation).await;
        self.finish_job(product, library, generation, JobKind::Repair, result)
            .await;
    }

    async fn repair(
        &self,
        product: &str,
        library: &Path,
        generation: u64,
    ) -> Result<String, Failure> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let (cancel, version) = {
            let entries = self.entries();
            entries
                .get(product)
                .and_then(|e| e.job.as_ref())
                .filter(|j| j.generation == generation)
                .map(|j| (j.cancel.clone(), j.version))
                .ok_or(DownloadError::Cancelled)?
        };
        let options = Options {
            cancel,
            ..self.options.clone()
        };
        self.cleared(product).await;
        let machine = self.machine(&setup);
        let lock = machine.lock(&id).map_err(|e| Failure::from(&e))?;
        let running = self.launcher.running().builds(&lock);

        let verified = {
            let _trust = self.trust_guard();
            repair::verify_active_build(&machine, &Self::trust(&setup), &lock, library, &running)
        };

        match verified {
            Ok(verified) => {
                let digest = verified.descriptor_digest();
                self.note_staging(product, generation, (library.to_owned(), digest));
                if options.cancel.is_cancelled() {
                    return Err(DownloadError::Cancelled.into());
                }
                let source = self.source(&setup, verified.track())?;
                let source = Arc::new(Throttled::new(source, self.limit.clone()));
                let (tx, mut rx) = mpsc::channel(16);
                let repaired = {
                    let forward = async {
                        while let Some(event) = rx.recv().await {
                            self.on_event(product, generation, event);
                        }
                    };
                    let run = repair::repair_verified(
                        &machine,
                        source,
                        &lock,
                        library,
                        &verified,
                        &running,
                        &options,
                        Some(tx),
                    );
                    let (res, ()) = tokio::join!(run, forward);
                    res
                };
                drop(lock);
                match repaired {
                    Ok(_) => {
                        self.forget_staging(product, generation, &(library.to_owned(), digest));
                        Ok(display(&library.join(product)))
                    }
                    // Only the current release and those just before it can be
                    // downloaded: install the current one instead.
                    Err(RepairError::Download(e)) if is_withdrawn(&e) => {
                        self.reinstall_for_repair(
                            &id, version, library, generation, &setup, &options,
                        )
                        .await
                    }
                    Err(e) => Err(repair_error(&e)),
                }
            }
            // Receipt or `.hub\` evidence is missing, damaged, moved or
            // revoked: reinstall the channel's current release under the
            // normal accepting rules (ADR 0004, "Reset permissions").
            Err(RepairError::NeedsReinstall(_)) => {
                drop(lock);
                self.reinstall_for_repair(&id, version, library, generation, &setup, &options)
                    .await
            }
            Err(e) => Err(repair_error(&e)),
        }
    }

    /// The installed build's record, if it is a later release than `accepted`
    /// of the same version. What each Windows user's hub has accepted is their
    /// own, so one that is new to a product may be offered an older release
    /// than is installed. Read it with the product's lock held.
    fn newer_installed(
        machine: &Machine,
        library: &Path,
        id: &ProductId,
        accepted: &AcceptedRelease,
    ) -> Option<ReleaseRecord> {
        let offered = accepted.record();
        installed_record(machine, library, id)
            .filter(|i| i.channel() == offered.channel() && i.position() > offered.position())
    }

    /// The version comes from files any local user can change, so this checks
    /// again that the player may have it and that this PC can run it.
    async fn reinstall_for_repair(
        &self,
        id: &ProductId,
        version: Version,
        library: &Path,
        generation: u64,
        setup: &Setup,
        options: &Options,
    ) -> Result<String, Failure> {
        let product = id.as_str();
        self.check_version(product, version)?;
        let track = Self::track(id, version)?;
        let source = self.source(setup, &track)?;
        let accepted = self.release(setup, &source, &track, options).await?;
        let digest = accepted.record().descriptor().blake3();
        self.note_staging(product, generation, (library.to_owned(), digest));
        if options.cancel.is_cancelled() {
            return Err(DownloadError::Cancelled.into());
        }
        let machine = self.machine(setup);
        let lock = machine.lock(id).map_err(|e| Failure::from(&e))?;
        // As for an install. The repair needs these very files, so it can't
        // leave it at the newer build.
        if Self::newer_installed(&machine, library, id, &accepted).is_some() {
            return Err(UiError::new(ErrorKind::Other, ONLY_OLDER).into());
        }
        let staging = machine
            .prepare_staging(&lock, library)
            .map_err(|e| Failure::from(&e))?;

        let (tx, mut rx) = mpsc::channel(16);
        let staged = {
            let forward = async {
                while let Some(event) = rx.recv().await {
                    self.on_event(product, generation, event);
                }
            };
            let source = Arc::new(Throttled::new(source, self.limit.clone()));
            let stage = download::stage(source, &accepted, &staging, options, Some(tx));
            let (staged, ()) = tokio::join!(stage, forward);
            staged?
        };

        {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            let (done, total) = entry.progress.unwrap_or((0, 0));
            let Some(job) = entry.job.as_mut().filter(|j| j.generation == generation) else {
                return Err(DownloadError::Cancelled.into());
            };
            if job.stop != Stop::None {
                return Err(DownloadError::Cancelled.into());
            }
            self.check_version(product, version)?;
            job.activating = true;
            entry.state = Some(ProductState::Repairing {
                step: Step::Installing,
                done_bytes: done.max(total),
                total_bytes: total,
                downloaded_bytes: 0,
            });
            self.emit(product, &entries);
        }
        let running = self.launcher.running().builds(&lock);
        let library_owned = library.to_owned();
        let activated = tokio::task::spawn_blocking(move || {
            let result = machine.reactivate(&lock, &library_owned, &staged, &accepted, &running);
            drop(lock);
            result
        })
        .await
        .map_err(|e| UiError::new(ErrorKind::Other, OTHER).with(e))?;
        match activated {
            Ok(_) => {
                self.forget_staging(product, generation, &(library.to_owned(), digest));
                Ok(display(&library.join(product)))
            }
            Err(e) => Err((&e).into()),
        }
    }

    // ---- Uninstall (#22) ----

    /// Uninstalls `product`: verifies its managed folder against signed
    /// evidence, removes only verified managed files (keeping player data),
    /// updates the Hub index, and emits `Uninstalling` -> `NotInstalled` on
    /// `hub://product`.
    pub async fn uninstall(self: &Arc<Self>, product: &str) -> Result<UninstallOutcome, UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let known = {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            if self.is_closing()
                || entry.job.is_some()
                || entry.launching
                || entry.discarding
                || entry.uninstalling
            {
                return Err(UiError::new(ErrorKind::Busy, BUSY));
            }
            if matches!(entry.state, Some(ProductState::Running { .. })) {
                return Err(UiError::new(ErrorKind::InUse, IN_USE));
            }
            entry.uninstalling = true;
            entry.state = Some(ProductState::Uninstalling);
            let known = entry.installed.clone();
            self.emit(product, &entries);
            known
        };

        let library = match known {
            Some(lib) => Ok(lib),
            None => self.locate_installed(&setup, product, &id),
        };
        let library = match library {
            Ok(lib) => lib,
            Err(err) => {
                let mut entries = self.entries();
                let entry = entries.entry(product.to_owned()).or_default();
                entry.uninstalling = false;
                entry.state = Some(ProductState::NotInstalled);
                self.emit(product, &entries);
                drop(entries);
                self.job_finished.notify_one();
                return Err(err);
            }
        };

        self.cleared(product).await;
        let this = Arc::clone(self);
        let id_owned = id.clone();
        let library_owned = library.clone();
        let setup_owned = setup.clone();
        let result = tokio::task::spawn_blocking(move || {
            let machine = this.machine(&setup_owned);
            let lock = machine.lock(&id_owned).map_err(UninstallError::Install)?;
            let running = this.launcher.running().builds(&lock);
            let _trust = this.trust_guard();
            uninstall::uninstall_product(
                &machine,
                &Self::trust(&setup_owned),
                &lock,
                &library_owned,
                &running,
            )
        })
        .await
        .map_err(|e| UiError::new(ErrorKind::Other, OTHER).with(e))
        .and_then(|r| r.map_err(|e| uninstall_error(&e)));

        let mut stopped = None;
        let outcome = {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            entry.uninstalling = false;
            match result {
                Ok(uninstalled) => {
                    entry.generation += 1;
                    entry.installed = None;
                    entry.installed_version = None;
                    entry.update = None;
                    stopped = entry.partial.take();
                    entry.progress = None;
                    entry.state = Some(ProductState::NotInstalled);
                    self.emit(product, &entries);
                    Ok(UninstallOutcome {
                        folder_removed: uninstalled.folder_removed,
                        left_behind: uninstalled
                            .left_behind
                            .into_iter()
                            .map(|item| LeftBehindView {
                                // `\\?\C:\…` as `C:\…`, as the webview shows
                                // the product's folder.
                                path: display(&plain_text(&item.path.to_string_lossy())),
                                kind: KeptKind::of(&item.reason),
                                reason: item.reason,
                            })
                            .collect(),
                        warnings: uninstalled.warnings,
                    })
                }
                Err(err) => {
                    let folder = Some(display(&library.join(product)));
                    entry.state = Some(ProductState::Failed {
                        error: err.clone(),
                        folder,
                        partial: entry.partial.as_ref().map(|p| p.kind),
                    });
                    self.emit(product, &entries);
                    Err(err)
                }
            }
        };
        if let Some(partial) = stopped {
            // What a stopped download left in another Library.
            let _ = self.discard(product, &partial.places).await;
        }
        self.job_finished.notify_one();
        outcome
    }

    // ---- Play ----

    /// Launches `product`'s active build. It shows as running until it and
    /// everything it started exit. One with the launch check first shows as
    /// starting, and what comes of it arrives as its state.
    ///
    /// A download that runs stops first, keeps what it has, and goes on when
    /// the product has closed. Activation can't be stopped, so Play is refused
    /// for that moment.
    pub async fn play_now(self: &Arc<Self>, product: &str) -> Result<(), UiError> {
        let ready = self.ready_to_play(product)?;
        let mut stopping = false;
        let played = match self.make_way(product, &mut stopping).await {
            Ok(cancel) => {
                let (this, name) = (Arc::clone(self), product.to_owned());
                tokio::task::spawn_blocking(move || this.start(&name, ready, cancel))
                    .await
                    .unwrap_or_else(|e| {
                        self.release_play(product);
                        Err(UiError::new(ErrorKind::Other, OTHER).with(e))
                    })
            }
            Err(e) => Err(e),
        };
        // Refused at once, so there is no exit to wait for. An error that shows
        // as the product's state stays, beside Resume.
        let shown = matches!(
            self.entries().get(product).and_then(|e| e.state.as_ref()),
            Some(ProductState::Failed { .. })
        );
        if stopping && played.is_err() && !shown {
            self.after_play(product.to_owned());
        }
        played
    }

    /// What Play needs before it touches anything.
    fn ready_to_play(&self, product: &str) -> Result<Ready, UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        // A Library can move to another PC with its drive.
        if !self.cpu_supported(product) {
            return Err(UiError::new(ErrorKind::Unavailable, CPU_UNSUPPORTED));
        }
        let checked = self.launcher.is_checked(&id);
        if checked {
            let issuer = self
                .issuer
                .as_ref()
                .ok_or_else(|| UiError::new(ErrorKind::Unavailable, NO_LICENCE_CHECK))?;
            if !issuer.signed_in() {
                return Err(UiError::new(ErrorKind::SignIn, NOT_SIGNED_IN));
            }
        }
        Ok(Ready { setup, id, checked })
    }

    /// Claims the product for Play once nothing is in the way that ends soon:
    /// a download, which is asked to stop and noted in `stopping`, or a check
    /// that is clearing out old downloads and holds the product's lock. Looking
    /// and claiming are one step, so nothing can start in between.
    async fn make_way(&self, product: &str, stopping: &mut bool) -> Result<Cancel, UiError> {
        loop {
            {
                let mut entries = self.entries();
                let entry = entries.entry(product.to_owned()).or_default();
                let installed = entry.installed.is_some();
                match entry.job.as_mut().filter(|j| j.kind == JobKind::Install) {
                    Some(job) if installed => {
                        // One that is ending after an earlier stop ends by itself.
                        if job.stop == Stop::None {
                            job.request_stop(Stop::Yield)?;
                        } else {
                            job.stop = job.stop.max(Stop::Yield);
                        }
                        *stopping = true;
                    }
                    _ if entry.clearing && !self.is_closing() => {}
                    _ => return self.claim_play(entry),
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Keeps everything else off the product until [`Library::start`] is done.
    fn claim_play(&self, entry: &mut Entry) -> Result<Cancel, UiError> {
        if self.is_closing()
            || entry.job.is_some()
            || entry.launching
            || entry.discarding
            || entry.clearing
            || entry.uninstalling
            || matches!(entry.state, Some(ProductState::Running { .. }))
        {
            return Err(UiError::new(ErrorKind::Busy, BUSY));
        }
        let cancel = Cancel::default();
        entry.launching = true;
        entry.start_cancel = Some(cancel.clone());
        Ok(cancel)
    }

    /// The start is over, and nothing runs.
    fn release_play(&self, product: &str) {
        if let Some(entry) = self.entries().get_mut(product) {
            entry.launching = false;
            entry.ending = false;
            entry.start_cancel = None;
        }
        self.job_finished.notify_one();
    }

    /// Play, refused if anything else is going on.
    #[cfg(test)]
    fn play(self: &Arc<Self>, product: &str) -> Result<(), UiError> {
        let ready = self.ready_to_play(product)?;
        let cancel = self.claim_play(self.entries().entry(product.to_owned()).or_default())?;
        self.start(product, ready, cancel)
    }

    /// Starts the product that [`Library::claim_play`] claimed.
    fn start(self: &Arc<Self>, product: &str, ready: Ready, cancel: Cancel) -> Result<(), UiError> {
        let Ready { setup, id, checked } = ready;
        let known = self
            .entries()
            .get(product)
            .and_then(|e| e.installed.clone());
        let library = match known.map_or_else(|| self.find_installed(&setup, &id), |l| Ok(Some(l)))
        {
            Ok(Some(library)) => library,
            other => {
                self.release_play(product);
                return Err(other.err().unwrap_or_else(|| {
                    UiError::new(ErrorKind::Other, "This product isn't installed.")
                }));
            }
        };
        let play = Play {
            hub: Arc::clone(self),
            product: product.to_owned(),
            folder: display(&library.join(product)),
            library,
            id,
            setup,
            cancel,
            signed_out: self.signed_out.load(Ordering::SeqCst),
        };
        if checked {
            play.show(
                true,
                ProductState::Starting {
                    folder: play.folder.clone(),
                },
            );
        }
        // A refused launch of an installed product is its state until
        // something else happens, so the webview shows the error with its
        // next step (Repair, say) beside Play (#117).
        let (machine, launched) = match play.launch() {
            Ok(started) => started,
            Err(Some(error)) => {
                play.fail(error.clone());
                return Err(error);
            }
            Err(None) => {
                play.stopped();
                return Ok(());
            }
        };
        if !launched.is_waiting() {
            play.running();
        }
        let failed = play.clone();
        std::thread::Builder::new()
            .name("buildmed-product-wait".into())
            .spawn(move || play.run(machine, launched))
            .map_err(|e| {
                let error = UiError::new(ErrorKind::Other, OTHER).with(e);
                if checked {
                    failed.fail(error.clone());
                }
                error
            })?;
        Ok(())
    }

    /// Stops a start that hasn't got its pass yet. Once it has, the product is
    /// running and this does nothing.
    pub fn cancel_play(&self, product: &str) -> Result<(), UiError> {
        self.product(product)?;
        if let Some(cancel) = self
            .entries()
            .get(product)
            .and_then(|e| e.start_cancel.as_ref())
        {
            cancel.cancel();
        }
        Ok(())
    }
}

/// How long a closing hub waits for a refused product to be gone. It has no
/// pass, and one that is stuck in Windows mustn't keep the hub open.
const LAST_ENDING: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// How long a refused product gets to exit by itself.
const REFUSED_GRACE: Duration = Duration::from_secs(10);

/// A product Play may start, as far as can be told without touching it.
struct Ready {
    setup: Setup,
    id: ProductId,
    /// It starts only with a pass.
    checked: bool,
}

/// One press of Play, from the first check to the product's exit.
struct Play<P: Spawn> {
    hub: Arc<Library<P>>,
    product: String,
    id: ProductId,
    setup: Setup,
    library: PathBuf,
    /// The product's folder, for the webview.
    folder: String,
    cancel: Cancel,
    /// [`Library::signed_out`] when it began.
    signed_out: u64,
}

// Derived, it would ask for `P: Clone`.
impl<P: Spawn> Clone for Play<P> {
    fn clone(&self) -> Self {
        Self {
            hub: Arc::clone(&self.hub),
            product: self.product.clone(),
            id: self.id.clone(),
            setup: self.setup.clone(),
            library: self.library.clone(),
            folder: self.folder.clone(),
            cancel: self.cancel.clone(),
            signed_out: self.signed_out,
        }
    }
}

impl<P: Spawn + 'static> Play<P> {
    /// Sets the product's state. `launching` keeps every other operation on
    /// it out, and Cancel available. A hub that is closing starts nothing.
    fn show(&self, launching: bool, state: ProductState) {
        let mut entries = self.hub.entries();
        if launching && self.hub.is_closing() {
            self.cancel.cancel();
        }
        let entry = entries.entry(self.product.clone()).or_default();
        entry.launching = launching;
        entry.ending = false;
        entry.start_cancel = launching.then(|| self.cancel.clone());
        entry.state = Some(state);
        self.hub
            .settle_failure(&self.product, entry, Some(self.signed_out));
        self.hub.emit(&self.product, &entries);
        self.hub.job_finished.notify_one();
    }

    fn running(&self) {
        self.show(
            false,
            ProductState::Running {
                folder: self.folder.clone(),
            },
        );
    }

    fn fail(&self, error: UiError) {
        let partial = {
            let entries = self.hub.entries();
            let entry = entries.get(&self.product);
            entry.and_then(|e| e.partial.as_ref()).map(|p| p.kind)
        };
        self.show(
            false,
            ProductState::Failed {
                error,
                folder: Some(self.folder.clone()),
                partial,
            },
        );
    }

    /// Checks the build and starts it. `Err` is what to tell the player, or
    /// `None` if they cancelled it first, which starts nothing.
    fn launch(&self) -> Result<(Machine, Launched), Option<UiError>> {
        let machine = self.hub.machine(&self.setup);
        let launched = {
            let _trust = self.hub.trust_guard();
            let trust = Library::<P>::trust(&self.setup);
            self.hub
                .launcher
                .launch_unless(&self.cancel, &machine, &trust, &self.library, &self.id)
        }
        .map_err(|e| match e {
            LaunchError::Cancelled => None,
            e => Some(launch_error(&e)),
        })?;
        Ok((machine, launched))
    }

    /// Follows a started product to its end.
    fn run(self, mut machine: Machine, mut launched: Launched) {
        let mut tried_again = false;
        loop {
            let had_check = launched.is_waiting();
            if had_check && let Err(ended) = self.answer(&mut launched) {
                self.end_refused(&machine, launched);
                return match ended {
                    Some(error) => self.fail(error),
                    // Cancelled: as it was before Play.
                    None => self.stopped(),
                };
            }
            let exited = match launched.wait() {
                Ok(exited) => exited,
                // The engine keeps counting a build whose exit it couldn't
                // confirm, so the product stays Running.
                Err(_) => return,
            };
            let _ = self.hub.launcher.collect_after_exit(&machine, &exited);
            // It was given a pass and left all the same. Once more, from the
            // beginning.
            if had_check && exited.exit.code == Some(REFUSED_EXIT) {
                if tried_again {
                    return self.fail(UiError::new(ErrorKind::Other, PASS_NOT_TAKEN));
                }
                tried_again = true;
                self.show(
                    true,
                    ProductState::Starting {
                        folder: self.folder.clone(),
                    },
                );
                match self.launch() {
                    Ok(next) => (machine, launched) = next,
                    Err(Some(error)) => return self.fail(error),
                    Err(None) => return self.stopped(),
                }
                continue;
            }
            if !self.hub.launcher.running().is_running(&self.id) {
                self.stopped();
            }
            return;
        }
    }

    /// Answers the product's launch check. `Err` is the end of this start:
    /// what to tell the player, or `None` if they cancelled it.
    fn answer(&self, launched: &mut Launched) -> Result<(), Option<UiError>> {
        let didnt_start = |why: String| Some(UiError::new(ErrorKind::Other, DIDNT_START).with(why));
        let Some(issuer) = &self.hub.issuer else {
            return Err(Some(UiError::new(ErrorKind::Unavailable, NO_LICENCE_CHECK)));
        };
        let answer = launched.answer(issuer.as_ref(), &self.cancel, &self.hub.limits);
        match tauri::async_runtime::block_on(answer) {
            Some(Answered::Pass) => {
                self.running();
                Ok(())
            }
            Some(Answered::Refused(Refusal::Cancelled) | Answered::Stopped(NoStart::Cancelled)) => {
                Err(None)
            }
            Some(Answered::Refused(refusal)) => Err(Some(refusal_error(&refusal))),
            Some(Answered::Stopped(why)) => Err(didnt_start(why.to_string())),
            None => Err(didnt_start("it wasn't waiting for an answer".into())),
        }
    }

    /// Sees a product without a pass out. It exits by itself; one that doesn't
    /// is stopped, at once if the hub is closing.
    fn end_refused(&self, machine: &Machine, mut launched: Launched) {
        if let Some(entry) = self.hub.entries().get_mut(&self.product) {
            entry.ending = true;
        }
        self.hub.job_finished.notify_one();
        let until = Instant::now() + REFUSED_GRACE;
        while Instant::now() < until
            && !self.hub.is_closing()
            && matches!(launched.is_running(), Ok(true))
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        // One that can't be stopped has no pass and waits for nothing here:
        // dropping it keeps its build counted as running until it exits.
        if launched.stop().is_err() {
            return;
        }
        if let Ok(exited) = launched.wait() {
            let _ = self.hub.launcher.collect_after_exit(machine, &exited);
        }
    }

    /// The product has exited: its state is what's on the disk again.
    fn stopped(self) {
        {
            let mut entries = self.hub.entries();
            if let Some(entry) = entries.get_mut(&self.product)
                && matches!(
                    entry.state,
                    Some(ProductState::Running { .. } | ProductState::Starting { .. })
                )
            {
                entry.state = None;
            }
            // In one step with the state: the next start may claim the product
            // the moment this lets go.
            if let Some(entry) = entries.get_mut(&self.product) {
                entry.launching = false;
                entry.ending = false;
                entry.start_cancel = None;
            }
        }
        self.hub.job_finished.notify_one();
        (self.hub.exited)();
        self.hub.refresh(&self.product, true);
        self.hub.after_play(self.product);
    }
}

// ---- Library folders ----

/// Whether two paths name the same folder as written: compared without
/// case on Windows, as NTFS does, and with either separator.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\");
        let text = text.trim_end_matches('\\').to_owned();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    norm(a) == norm(b)
}

/// Whether `inner` is `outer` or inside it, by the same comparison.
fn within(inner: &Path, outer: &Path) -> bool {
    let norm = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\");
        let mut text = text.trim_end_matches('\\').to_owned();
        if cfg!(windows) {
            text = text.to_lowercase();
        }
        text.push('\\');
        text
    };
    norm(inner).starts_with(&norm(outer))
}

/// Checks a Library path the player typed, as text, before anything opens
/// it: a full path on a drive, no `.` or `..` components, not one of the
/// hub's own folders, not inside a product folder or another Library, and
/// no other Library inside it. It is never resolved here: the engine opens
/// it from the volume root and refuses links and network paths on the way
/// (ADR 0004).
fn check_library(raw: &str, setup: &Setup, libraries: &[PathBuf]) -> Result<PathBuf, UiError> {
    let folder_error = |message: &str| UiError::new(ErrorKind::Folder, message);
    let full_path = "Type a full folder path on a local drive, such as D:\\BuildMed Library.";
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(folder_error("Choose a folder to install to."));
    }
    #[cfg(windows)]
    let (root, rest) = {
        let bytes = raw.as_bytes();
        if !(bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
        {
            return Err(folder_error(full_path));
        }
        (format!("{}:\\", raw[..1].to_ascii_uppercase()), &raw[3..])
    };
    #[cfg(not(windows))]
    let (root, rest) = {
        if !raw.starts_with('/') {
            return Err(folder_error(full_path));
        }
        ("/".to_owned(), &raw[1..])
    };
    let parts: Vec<&str> = rest
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return Err(folder_error(full_path));
    }
    let mut path = PathBuf::from(root);
    path.extend(&parts);
    for own in [&setup.state, &setup.trust.checkpoint_dir()] {
        if within(&path, own) || within(own, &path) {
            return Err(folder_error(
                "That folder belongs to BuildMed Hub itself. Choose another one.",
            ));
        }
    }
    // A Library inside a product's folder would be removed with that
    // product's old builds.
    if parts
        .iter()
        .any(|part| INSTALLABLE.iter().any(|id| part.eq_ignore_ascii_case(id)))
    {
        return Err(folder_error(
            "BuildMed Hub uses that folder name for a product. Choose another folder.",
        ));
    }
    for library in libraries {
        if same_path(&path, library) {
            return Ok(library.clone());
        }
        if within(&path, library) || within(library, &path) {
            return Err(folder_error(
                "That folder is inside another Library, or holds one. Choose another one.",
            ));
        }
    }
    Ok(path)
}

/// Free space for a Library, from its nearest existing folder, opened from
/// the volume root through the engine's `Fs` seam: a link on the way is
/// refused here, before anything is fetched.
fn probe_library(library: &Path) -> Result<Option<u64>, UiError> {
    let Some(existing) = library.ancestors().find(|p| p.is_dir()) else {
        return Ok(None);
    };
    let fs = OsFs;
    match fs.open_path(existing) {
        Ok(dir) => Ok(fs.free_space(&dir).ok()),
        Err(FsError::Unsafe) => Err(UiError::new(
            ErrorKind::Folder,
            "This folder, or one above it, is a link or shortcut folder, so BuildMed Hub won't install there. Choose another folder.",
        )),
        Err(e @ FsError::Unsupported(_)) => Err(UiError::new(ErrorKind::Folder, NOT_NTFS).with(e)),
        Err(_) => Ok(None),
    }
}

const NOT_NTFS: &str =
    "BuildMed Hub installs only on NTFS drives. Choose a folder on another drive.";

/// Creates a missing custom Library through the `Fs` seam
/// ([`crate::config::create_folders`]): a link on the way is refused, never
/// written through.
fn create_library(library: &Path) -> Result<(), UiError> {
    crate::config::create_folders(library).map_err(|e| {
        let message = match e {
            FsError::Unsafe => {
                "This folder, or one above it, is a link or shortcut folder, so BuildMed Hub won't install there. Choose another folder."
            }
            FsError::NotFound => "That drive isn't available.",
            FsError::Unsupported(_) => NOT_NTFS,
            _ => "BuildMed Hub can't create this folder. Choose another one.",
        };
        UiError::new(ErrorKind::Folder, message).with(e)
    })
}

#[cfg(test)]
mod tests;
