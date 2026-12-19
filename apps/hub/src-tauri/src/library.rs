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
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hub_engine::digest::Blake3Digest;
use hub_engine::download::{
    self, Cancel, DownloadError, Event, FolderSource, ObjectKey, Options, Phase, Progress, Source,
    SourceError, Track, WorkerSource,
};
use hub_engine::id::{Channel, ProductId};
use hub_engine::install::fs::{Fs, OsFs};
use hub_engine::install::{InstallError, Machine, SPACE_RESERVE};
use hub_engine::launch::{LaunchError, Launcher, OsSpawner, Spawn, this_platform};
use hub_engine::tester_key::{KeyStore, StoreError, TesterKeys};
use hub_engine::trust::{AcceptedRelease, Evidence, Trust, TrustError};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::config::{Config, Setup, SourceConfig, plain};
use crate::trust_store::DevTrustStore;

/// The products the hub can install now. MedSim is "Coming soon" and lives
/// only in the UI's catalog.
pub const INSTALLABLE: [&str; 1] = ["hub-test-app"];
const CHANNEL: &str = "stable";
/// The event every [`ProductView`] change goes out on.
pub const EVENT: &str = "hub://product";

// ---- What the webview sees ----

/// One product's state, as the webview renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductView {
    pub product: String,
    #[serde(flatten)]
    pub state: ProductState,
    /// The player's auto-update choice, stored for #20.
    pub auto_update: bool,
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
    Preparing,
    Installing {
        step: Step,
        done_bytes: u64,
        total_bytes: u64,
        downloaded_bytes: u64,
    },
    /// Stopped by the player (`resume_at` is `None`) or by the daily quota
    /// until `resume_at` (Unix seconds).
    Paused {
        done_bytes: u64,
        total_bytes: u64,
        resume_at: Option<u64>,
    },
    Installed {
        folder: String,
    },
    Running {
        folder: String,
    },
    /// The last operation failed. `folder` is set if a build is still
    /// installed there, so Play still works.
    Failed {
        error: UiError,
        folder: Option<String>,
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
    /// What a fresh install downloads (each distinct chunk once, as stored).
    pub download_bytes: u64,
    /// What the installed build holds.
    pub installed_bytes: u64,
    /// Free space on the Library's volume, if it could be read.
    pub free_bytes: Option<u64>,
    /// Whether the free space covers the install and the engine's reserve.
    pub enough_space: bool,
    pub auto_update: bool,
}

/// An error the webview shows: a kind it can branch on, a sentence for the
/// player, and the engine's own detail. None of them ever holds the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiError {
    pub kind: ErrorKind,
    pub message: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No tester key, or one the Worker doesn't know: ask for a key.
    NoKey,
    KeyRevoked,
    /// The source couldn't be reached through every retry.
    Offline,
    DiskFull,
    /// Something failed its signature or hash check.
    Verification,
    /// The source has no such release.
    NotFound,
    /// Another operation on this product is running.
    Busy,
    /// The chosen folder can't be used.
    Folder,
    /// The machine folders setup makes are missing or unsafe.
    Setup,
    /// Installs aren't set up in this build.
    Unavailable,
    Other,
}

impl UiError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail: None,
        }
    }

    fn with(mut self, detail: impl ToString) -> Self {
        self.detail = Some(detail.to_string());
        self
    }
}

// ---- Errors, in the player's words ----

const NO_KEY: &str = "A tester key is needed to download products. Paste the key you were given in Settings, Account.";
const KEY_UNKNOWN: &str = "The download service doesn't recognise your tester key. Check it in Settings, Account, or ask BuildMed for a new one.";
const KEY_REVOKED: &str =
    "Your tester key was revoked. Ask BuildMed for a new one, then paste it in Settings, Account.";
const OFFLINE: &str = "BuildMed Hub can't reach the download service. Check your internet connection, then try again.";
const DISK_FULL: &str =
    "There isn't enough free space in this Library. Free some space or choose another folder.";
const VERIFICATION: &str = "A download failed its security check, so nothing was installed. Try again; if it keeps happening, tell BuildMed.";
const NOT_FOUND: &str = "This product isn't available for download yet.";
const BUSY: &str = "BuildMed Hub is already working on this product. Wait for it to finish.";
const SETUP: &str =
    "BuildMed Hub's folders are missing or damaged. Run BuildMed Hub's setup again to repair them.";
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

fn quota(resume_at: u64) -> UiError {
    UiError::new(
        ErrorKind::Offline,
        "Today's download limit is used up. Downloads resume after midnight UTC.",
    )
    .with(format!("resume_at={resume_at}"))
}

pub fn trust_error(error: &TrustError) -> UiError {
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
    let e = match error {
        LaunchError::Busy => UiError::new(K::Busy, BUSY),
        LaunchError::Install(e) => return install_error(e),
        LaunchError::NotInstalled => UiError::new(K::Other, "This product isn't installed."),
        LaunchError::Elevated | LaunchError::ElevationUnknown(_) => UiError::new(
            K::Other,
            "BuildMed Hub is running as administrator, so it won't start products. Restart it normally.",
        ),
        LaunchError::Unsafe { .. }
        | LaunchError::Evidence { .. }
        | LaunchError::Trust(_)
        | LaunchError::WrongBuild(_)
        | LaunchError::Moved
        | LaunchError::ExtraFile { .. }
        | LaunchError::MissingFile { .. }
        | LaunchError::Tampered { .. } => UiError::new(
            K::Verification,
            "The installed files failed their security check, so the product wasn't started. Install it again.",
        ),
        _ => UiError::new(K::Other, OTHER),
    };
    e.with(error)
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
    /// Libraries the player installed into, besides the default one.
    libraries: Vec<PathBuf>,
}

// ---- The service ----

type Emit = Box<dyn Fn(&ProductView) + Send + Sync>;

/// What one product is doing in this hub.
#[derive(Default)]
struct Entry {
    state: Option<ProductState>,
    /// The running install, if any.
    job: Option<Job>,
    /// The release offered in the "Install to" dialog, reused by Install.
    offer: Option<Offer>,
    /// The Library the product is installed in, if it is.
    installed: Option<PathBuf>,
    /// The last progress seen, shown while paused.
    progress: Option<(u64, u64)>,
    /// A paused download's Library and staging folder (its descriptor's
    /// digest), for Resume and Cancel.
    paused: Option<(PathBuf, Option<Blake3Digest>)>,
    /// Bumped by every install run, so a stale quota timer does nothing.
    generation: u64,
}

struct Job {
    cancel: Cancel,
    stop: Stop,
    digest: Option<Blake3Digest>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    None,
    Pause,
    Cancel,
}

#[derive(Clone)]
struct Offer {
    library: PathBuf,
    accepted: AcceptedRelease,
    evidence: Evidence,
}

/// The product service behind the Tauri commands.
pub struct Library<P: Spawn = OsSpawner> {
    setup: Result<Setup, String>,
    keys: Result<TesterKeys<Box<dyn KeyStore>>, StoreError>,
    settings_path: Option<PathBuf>,
    settings: Mutex<Settings>,
    launcher: Launcher<P>,
    options: Options,
    now: fn() -> u64,
    entries: Mutex<BTreeMap<String, Entry>>,
    emit: Emit,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

impl Library<OsSpawner> {
    pub fn new(
        config: Config,
        keys: Result<TesterKeys<Box<dyn KeyStore>>, StoreError>,
        settings_path: Option<PathBuf>,
        emit: Emit,
    ) -> Self {
        Self::with_launcher(config, keys, settings_path, Launcher::new(), emit)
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
        let settings = settings_path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            setup: config.setup,
            keys,
            settings_path,
            settings: Mutex::new(settings),
            launcher,
            options: Options::default(),
            now: unix_now,
            entries: Mutex::new(BTreeMap::new()),
            emit,
        }
    }

    #[cfg(test)]
    fn with_options(mut self, options: Options, now: fn() -> u64) -> Self {
        self.options = options;
        self.now = now;
        self
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().unwrap_or_else(|e| e.into_inner())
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
        self.settings()
            .auto_update
            .get(product)
            .copied()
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
            let temp = path.with_extension("json.new");
            if std::fs::write(&temp, bytes).is_ok() {
                let _ = std::fs::rename(&temp, path);
            }
        }
    }

    fn machine(&self, setup: &Setup) -> Machine {
        let mut libraries = vec![setup.library.clone()];
        for library in &self.settings().libraries {
            if !libraries.contains(library) {
                libraries.push(library.clone());
            }
        }
        Machine::new(&setup.state, libraries)
    }

    fn trust(setup: &Setup) -> Trust<DevTrustStore> {
        Trust::new(setup.embedded.clone(), DevTrustStore::new(&setup.trust))
    }

    fn source(&self, setup: &Setup) -> Result<AnySource, UiError> {
        match &setup.source {
            SourceConfig::Folder(path) => Ok(AnySource::Folder(FolderSource::new(path))),
            SourceConfig::Worker(origin) => {
                let keys = self
                    .keys
                    .as_ref()
                    .map_err(|e| UiError::new(ErrorKind::NoKey, NO_KEY).with(e))?;
                let key = keys
                    .current()
                    .map_err(|e| UiError::new(ErrorKind::NoKey, NO_KEY).with(e))?
                    .ok_or_else(|| UiError::new(ErrorKind::NoKey, NO_KEY))?;
                WorkerSource::new(origin, key)
                    .map(AnySource::Worker)
                    .map_err(|e| UiError::new(ErrorKind::Unavailable, OTHER).with(e))
            }
        }
    }

    fn track(product: &ProductId) -> Result<Track, UiError> {
        let (os, arch) = this_platform().ok_or_else(|| {
            UiError::new(
                ErrorKind::Unavailable,
                "Products don't run on this computer yet.",
            )
        })?;
        Ok(Track {
            product: product.clone(),
            channel: Channel::parse(CHANNEL).expect("a valid channel"),
            os,
            arch,
        })
    }

    /// Fetches and accepts `track`'s release, checking it is the release
    /// asked for.
    async fn release(
        &self,
        setup: &Setup,
        source: &AnySource,
        track: &Track,
        options: &Options,
    ) -> Result<(AcceptedRelease, Evidence), Failure> {
        let evidence = download::fetch_evidence(source, track, options).await?;
        let accepted = Self::trust(setup)
            .accept(&evidence, (self.now)())
            .map_err(|e| trust_error(&e))?;
        let record = accepted.record();
        if record.product() != &track.product
            || record.channel() != &track.channel
            || record.os() != track.os
            || record.arch() != track.arch
        {
            return Err(UiError::new(ErrorKind::Verification, VERIFICATION)
                .with("the signed record is for another product, channel or platform")
                .into());
        }
        Ok((accepted, evidence))
    }

    fn emit(&self, product: &str, entries: &BTreeMap<String, Entry>) {
        if let Some(view) = self.view(product, entries) {
            (self.emit)(&view);
        }
    }

    fn view(&self, product: &str, entries: &BTreeMap<String, Entry>) -> Option<ProductView> {
        let state = entries.get(product)?.state.clone()?;
        Some(ProductView {
            product: product.to_owned(),
            state,
            auto_update: self.auto_update(product),
        })
    }

    fn set(&self, product: &str, state: ProductState) {
        let mut entries = self.entries();
        entries.entry(product.to_owned()).or_default().state = Some(state);
        self.emit(product, &entries);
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
        // The index holds the canonical path; the UI shows its plain form.
        let library = plain(Path::new(&entry.library));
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

    /// Re-reads `product`'s state from disk. A running install or launch, a
    /// pause, or (unless `force`) a failure stays as it is.
    fn refresh(&self, product: &str, force: bool) {
        let keep = {
            let entries = self.entries();
            entries.get(product).is_some_and(|e| {
                e.job.is_some()
                    || matches!(
                        e.state,
                        Some(ProductState::Running { .. } | ProductState::Paused { .. })
                    )
                    || (!force && matches!(e.state, Some(ProductState::Failed { .. })))
            })
        };
        if keep {
            return;
        }
        let (state, installed) = match self.setup() {
            Err(e) => (ProductState::Unavailable { message: e.message }, None),
            Ok(setup) => match self
                .product(product)
                .and_then(|id| self.find_installed(setup, &id))
            {
                Ok(Some(library)) => {
                    let folder = display(&library.join(product));
                    (ProductState::Installed { folder }, Some(library))
                }
                Ok(None) => (ProductState::NotInstalled, None),
                Err(error) => (
                    ProductState::Failed {
                        error,
                        folder: None,
                    },
                    None,
                ),
            },
        };
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        entry.installed = installed;
        if entry.state.as_ref() != Some(&state) {
            entry.state = Some(state);
            self.emit(product, &entries);
        }
    }

    // ---- Install to ----

    /// The "Install to" dialog's figures for `product` in `library` (the
    /// default Library if `None`).
    pub async fn offer(
        &self,
        product: &str,
        library: Option<String>,
    ) -> Result<InstallOffer, UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let library = match library {
            None => setup.library.clone(),
            Some(raw) => check_library(&raw, &setup)?,
        };
        let source = self.source(&setup)?;
        let track = Self::track(&id)?;
        let failure = |f: Failure| match f {
            Failure::Download(e) => download_error(&e),
            Failure::Ui(e) => e,
        };
        let (accepted, evidence) = self
            .release(&setup, &source, &track, &self.options)
            .await
            .map_err(failure)?;
        let (descriptor, _) = download::fetch_descriptor(&source, &accepted, &self.options)
            .await
            .map_err(|e| download_error(&e))?;
        let download_bytes = download::download_size(&descriptor);
        let installed_bytes = descriptor.total_length();
        let free_bytes = free_space(&library);
        // Staging holds the download, then activation moves or links it into
        // place, and the engine keeps a reserve free.
        let needed = installed_bytes
            .saturating_add(download_bytes.min(installed_bytes))
            .saturating_add(SPACE_RESERVE);
        let offer = InstallOffer {
            product: product.to_owned(),
            version: accepted.record().version().to_owned(),
            library: display(&library),
            folder: display(&library.join(product)),
            download_bytes,
            installed_bytes,
            free_bytes,
            enough_space: free_bytes.is_none_or(|free| free >= needed),
            auto_update: self.auto_update(product),
        };
        self.entries().entry(product.to_owned()).or_default().offer = Some(Offer {
            library,
            accepted,
            evidence,
        });
        Ok(offer)
    }

    // ---- Install, pause, resume, cancel ----

    /// Checks an install can start and marks it started. Run the returned
    /// [`Library::run_install`] on the async runtime.
    pub fn start_install(
        &self,
        product: &str,
        library: Option<String>,
        auto_update: Option<bool>,
    ) -> Result<PathBuf, UiError> {
        let setup = self.setup()?;
        self.product(product)?;
        let library = match library {
            None => {
                let entries = self.entries();
                let entry = entries.get(product);
                entry
                    .and_then(|e| e.paused.as_ref().map(|(library, _)| library.clone()))
                    .or_else(|| {
                        entry
                            .and_then(|e| e.offer.as_ref())
                            .map(|o| o.library.clone())
                    })
                    .unwrap_or_else(|| setup.library.clone())
            }
            Some(raw) => check_library(&raw, setup)?,
        };
        if let Some(choice) = auto_update {
            self.save_settings(|s| {
                s.auto_update.insert(product.to_owned(), choice);
            });
        }
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        if entry.job.is_some() || matches!(entry.state, Some(ProductState::Running { .. })) {
            return Err(UiError::new(ErrorKind::Busy, BUSY));
        }
        entry.generation += 1;
        entry.paused = None;
        entry.job = Some(Job {
            cancel: Cancel::default(),
            stop: Stop::None,
            digest: None,
        });
        entry.state = Some(ProductState::Preparing);
        self.emit(product, &entries);
        Ok(library)
    }

    /// Runs an install [`Library::start_install`] started, to the end: installed,
    /// paused, cancelled or failed.
    pub async fn run_install(self: Arc<Self>, product: String, library: PathBuf) {
        let result = self.install(&product, &library).await;
        let (stop, digest, generation, previous) = {
            let mut entries = self.entries();
            let entry = entries.entry(product.clone()).or_default();
            let job = entry.job.take();
            (
                job.as_ref().map_or(Stop::None, |j| j.stop),
                job.and_then(|j| j.digest),
                entry.generation,
                entry.installed.clone(),
            )
        };
        let previous_folder = previous.as_ref().map(|l| display(&l.join(&product)));
        let progress = self.entries().get(&product).and_then(|e| e.progress);
        let (done_bytes, total_bytes) = progress.unwrap_or((0, 0));
        let state = match result {
            Ok(folder) => {
                let mut entries = self.entries();
                let entry = entries.entry(product.clone()).or_default();
                entry.installed = Some(library.clone());
                entry.offer = None;
                entry.progress = None;
                drop(entries);
                self.save_settings(|s| {
                    if !s.libraries.contains(&library) {
                        s.libraries.push(library.clone());
                    }
                });
                ProductState::Installed { folder }
            }
            Err(Failure::Download(DownloadError::Cancelled)) if stop == Stop::Pause => {
                self.entries().entry(product.clone()).or_default().paused =
                    Some((library.clone(), digest));
                ProductState::Paused {
                    done_bytes,
                    total_bytes,
                    resume_at: None,
                }
            }
            Err(_) if stop == Stop::Cancel => {
                self.discard(&product, &library, digest).await;
                self.entries().entry(product.clone()).or_default().progress = None;
                match previous_folder {
                    Some(folder) => ProductState::Installed { folder },
                    None => ProductState::NotInstalled,
                }
            }
            Err(Failure::Download(DownloadError::DailyQuota { resume_at })) => {
                self.entries().entry(product.clone()).or_default().paused =
                    Some((library.clone(), digest));
                self.clone()
                    .resume_later(product.clone(), library.clone(), generation, resume_at);
                ProductState::Paused {
                    done_bytes,
                    total_bytes,
                    resume_at: Some(resume_at),
                }
            }
            Err(failure) => ProductState::Failed {
                error: match failure {
                    Failure::Download(e) => download_error(&e),
                    Failure::Ui(e) => e,
                },
                folder: previous_folder,
            },
        };
        self.set(&product, state);
    }

    async fn install(&self, product: &str, library: &Path) -> Result<String, Failure> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let cancel = {
            let entries = self.entries();
            let job = entries.get(product).and_then(|e| e.job.as_ref());
            job.map(|j| j.cancel.clone()).unwrap_or_default()
        };
        let options = Options {
            cancel,
            ..self.options.clone()
        };
        let source = Arc::new(self.source(&setup)?);
        let track = Self::track(&id)?;
        // The release offered in the dialog, if it is for this Library;
        // otherwise (a resume, a retry) it is fetched and checked again.
        let offered = self
            .entries()
            .get_mut(product)
            .and_then(|e| e.offer.take())
            .filter(|o| o.library == library);
        let (accepted, evidence) = match offered {
            Some(o) => (o.accepted, o.evidence),
            None => self.release(&setup, &source, &track, &options).await?,
        };
        let digest = accepted.record().descriptor().blake3();
        if let Some(job) = self.entries().get_mut(product).and_then(|e| e.job.as_mut()) {
            job.digest = Some(digest);
        }
        if options.cancel.is_cancelled() {
            return Err(DownloadError::Cancelled.into());
        }
        if library != setup.library {
            std::fs::create_dir_all(library).map_err(|e| {
                UiError::new(
                    ErrorKind::Folder,
                    "BuildMed Hub can't create this folder. Choose another one.",
                )
                .with(e)
            })?;
        }

        let machine = self.machine(&setup);
        let lock = machine.lock(&id).map_err(|e| Failure::from(&e))?;
        let staging = machine
            .prepare_staging(&lock, library)
            .map_err(|e| Failure::from(&e))?;

        let (tx, mut rx) = mpsc::channel(16);
        let staged = {
            let forward = async {
                while let Some(event) = rx.recv().await {
                    self.on_event(product, event);
                }
            };
            let stage = download::stage(source, &accepted, &staging, &options, Some(tx));
            let (staged, ()) = tokio::join!(stage, forward);
            staged?
        };

        let (done, total) = self
            .entries()
            .get(product)
            .and_then(|e| e.progress)
            .unwrap_or((0, 0));
        self.set(
            product,
            ProductState::Installing {
                step: Step::Installing,
                done_bytes: done.max(total),
                total_bytes: total,
                downloaded_bytes: 0,
            },
        );
        let running = self.launcher.running().builds(&lock);
        let library_owned = library.to_owned();
        let activated = tokio::task::spawn_blocking(move || {
            let result = machine.activate(&lock, &library_owned, &staged, &evidence, &running);
            drop(lock);
            result
        })
        .await
        .map_err(|e| UiError::new(ErrorKind::Other, OTHER).with(e))?;
        match activated {
            Ok(_) | Err(InstallError::AlreadyActive) => Ok(display(&library.join(product))),
            Err(e) => Err((&e).into()),
        }
    }

    fn on_event(&self, product: &str, event: Event) {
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
                if entry.job.as_ref().is_some_and(|j| j.stop != Stop::None) {
                    return;
                }
                entry.progress = Some((done_bytes, total_bytes));
                entry.state = Some(ProductState::Installing {
                    step,
                    done_bytes,
                    total_bytes,
                    downloaded_bytes,
                });
                self.emit(product, &entries);
            }
            // The engine also returns `DailyQuota`, which `run_install` handles.
            Event::Paused { .. } => {}
        }
    }

    fn stop(&self, product: &str, stop: Stop) -> Result<bool, UiError> {
        let mut entries = self.entries();
        let entry = entries.entry(product.to_owned()).or_default();
        if let Some(job) = entry.job.as_mut() {
            // Cancel wins over an earlier pause, never the other way round.
            if job.stop != Stop::Cancel {
                job.stop = stop;
            }
            job.cancel.cancel();
            let (done_bytes, total_bytes) = entry.progress.unwrap_or((0, 0));
            if stop == Stop::Pause {
                entry.state = Some(ProductState::Paused {
                    done_bytes,
                    total_bytes,
                    resume_at: None,
                });
                self.emit(product, &entries);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Pauses `product`'s download; staging keeps what arrived.
    pub fn pause(&self, product: &str) -> Result<(), UiError> {
        self.product(product)?;
        self.stop(product, Stop::Pause).map(|_| ())
    }

    /// Cancels `product`'s download or pause, and discards its staging. When
    /// a download is running, [`Library::run_install`] discards it as it ends.
    pub async fn cancel(&self, product: &str) -> Result<(), UiError> {
        self.product(product)?;
        if self.stop(product, Stop::Cancel)? {
            return Ok(());
        }
        let paused = {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            if !matches!(entry.state, Some(ProductState::Paused { .. })) {
                return Ok(());
            }
            // Bumping the generation stops a pending quota timer.
            entry.generation += 1;
            entry.progress = None;
            entry.state = None;
            entry.offer = None;
            entry.paused.take()
        };
        if let Some((library, digest)) = paused {
            self.discard(product, &library, digest).await;
        }
        self.refresh(product, true);
        Ok(())
    }

    async fn discard(&self, product: &str, library: &Path, digest: Option<Blake3Digest>) {
        let (Ok(setup), Ok(id), Some(digest)) = (self.setup(), self.product(product), digest)
        else {
            return;
        };
        let machine = self.machine(setup);
        let library = library.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            let lock = machine.lock(&id)?;
            machine.discard_staging(&lock, &library, digest)
        })
        .await;
    }

    /// Resumes a download paused by the quota once `resume_at` passes, unless
    /// the player resumed, cancelled or restarted it first.
    fn resume_later(
        self: Arc<Self>,
        product: String,
        library: PathBuf,
        generation: u64,
        resume_at: u64,
    ) {
        let wait = Duration::from_secs(resume_at.saturating_sub((self.now)()));
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(wait).await;
            let current = self
                .entries()
                .get(&product)
                .is_some_and(|e| e.generation == generation && e.job.is_none());
            if current
                && let Ok(library) = self.start_install(&product, Some(display(&library)), None)
            {
                self.run_install(product, library).await;
            }
        });
    }

    // ---- Play ----

    /// Launches `product`'s active build. It shows as running until it and
    /// everything it started exit.
    pub fn play(self: &Arc<Self>, product: &str) -> Result<(), UiError> {
        let setup = self.setup()?.clone();
        let id = self.product(product)?;
        let library = {
            let entries = self.entries();
            let entry = entries.get(product);
            if entry.is_some_and(|e| e.job.is_some()) {
                return Err(UiError::new(ErrorKind::Busy, BUSY));
            }
            entry.and_then(|e| e.installed.clone())
        };
        let library = match library {
            Some(library) => library,
            None => self
                .find_installed(&setup, &id)?
                .ok_or_else(|| UiError::new(ErrorKind::Other, "This product isn't installed."))?,
        };
        let machine = self.machine(&setup);
        let mut launched = self
            .launcher
            .launch(&machine, &Self::trust(&setup), &library, &id)
            .map_err(|e| launch_error(&e))?;
        let folder = display(&library.join(product));
        self.set(product, ProductState::Running { folder });
        let this = Arc::clone(self);
        let product = product.to_owned();
        std::thread::Builder::new()
            .name("buildmed-product-wait".into())
            .spawn(move || {
                if let Ok(exited) = launched.wait() {
                    let _ = this.launcher.collect_after_exit(&machine, &exited);
                }
                {
                    let mut entries = this.entries();
                    if let Some(entry) = entries.get_mut(&product) {
                        entry.state = None;
                    }
                }
                this.refresh(&product, true);
            })
            .map_err(|e| UiError::new(ErrorKind::Other, OTHER).with(e))?;
        Ok(())
    }
}

/// Checks a Library path the player typed: absolute, and not a machine
/// folder. The engine refuses links and network paths when it opens it.
fn check_library(raw: &str, setup: &Setup) -> Result<PathBuf, UiError> {
    let folder_error = |message: &str| UiError::new(ErrorKind::Folder, message);
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(folder_error("Choose a folder to install to."));
    }
    let path = PathBuf::from(raw);
    #[cfg(windows)]
    let absolute = {
        let bytes = raw.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
    };
    #[cfg(not(windows))]
    let absolute = path.is_absolute();
    if !absolute || raw.contains("..") {
        return Err(folder_error(
            "Type a full folder path on a local drive, such as D:\\BuildMed Library.",
        ));
    }
    let resolved = plain(&path);
    for machine in [&setup.state, &setup.trust] {
        if resolved.starts_with(machine) || machine.starts_with(&resolved) {
            return Err(folder_error(
                "That folder belongs to BuildMed Hub itself. Choose another one.",
            ));
        }
    }
    Ok(resolved)
}

/// Free space on the volume of `path`, or of its nearest existing parent.
fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.is_dir())?;
    let fs = OsFs;
    let dir = fs.open_path(&plain(existing)).ok()?;
    fs.free_space(&dir).ok()
}

#[cfg(test)]
mod tests;
