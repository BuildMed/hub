//! Settings' Library and Downloads sections (#36).
//!
//! - **Library:** every Library the Hub index lists, with the default one
//!   and the ones this player installed into, each with its free space, the
//!   space BuildMed products use in it, and its products. The player can add
//!   a Library (it is checked like a folder typed in "Install to", created,
//!   and registered in the Hub index), pick the default for new installs,
//!   and open one in File Explorer. The index is user-writable, so its paths
//!   are only hints: each is opened from the volume root, refusing links,
//!   before anything is read from it or shown in Explorer.
//! - **Downloads:** whether new installs update automatically (a product's
//!   own choice wins), and an optional download speed limit, applied to
//!   running downloads at once (`throttle`).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use hub_engine::id::BuildId;
use hub_engine::install::fs::{Fs, FsError, OsFs};
use hub_engine::launch::Spawn;
use serde::Serialize;

use super::{
    ErrorKind, Library, UiError, check_library, create_library, display, install_error, plain_text,
    same_path,
};
use crate::config::Setup;

/// One Library, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryInfo {
    pub path: String,
    /// New installs go here unless the player picks another folder.
    pub is_default: bool,
    /// `%ProgramFiles%\BuildMed\Library`, which setup made.
    pub is_machine: bool,
    /// The folder could be opened (its drive is connected, and nothing on
    /// the way is a link).
    pub available: bool,
    pub free_bytes: Option<u64>,
    /// What the products' active builds hold.
    pub used_bytes: u64,
    /// The product IDs installed here.
    pub products: Vec<String>,
}

/// Settings' Downloads section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DownloadPrefs {
    /// Whether a new install updates automatically, unless the player
    /// chooses otherwise in "Install to".
    pub auto_update: bool,
    /// Bytes per second, or `None` for no limit.
    pub limit: Option<u64>,
}

/// The slowest limit accepted: 64 KB/s. Anything slower would make a
/// MedSim-sized download take weeks.
pub const MIN_LIMIT: u64 = 64 * 1024;
/// The fastest: 10 GB/s, past any connection.
pub const MAX_LIMIT: u64 = 10 * 1024 * 1024 * 1024;

const NOT_LISTED: &str = "That folder isn't one of your Libraries.";
const UNSAFE: &str = "This folder, or one above it, is a link or shortcut folder, so BuildMed Hub won't use it. Choose another folder.";

impl<P: Spawn + 'static> Library<P> {
    /// The Library new installs go to: the player's choice if it is still
    /// one of theirs, otherwise `%ProgramFiles%\BuildMed\Library`.
    pub(super) fn default_library(&self, setup: &Setup) -> PathBuf {
        // The settings lock is released before `libraries` takes it again.
        let chosen = self.settings().default_library.clone();
        chosen
            .filter(|chosen| self.libraries(setup).iter().any(|l| same_path(l, chosen)))
            .unwrap_or_else(|| setup.library.clone())
    }

    /// Every Library: the default, the player's, and any the Hub index lists
    /// (another Windows user's, say), in that order, each once.
    fn known_libraries(&self, setup: &Setup) -> Result<(Vec<PathBuf>, Vec<IndexedHere>), UiError> {
        let machine = self.machine(setup);
        let loaded = machine.index().map_err(|e| install_error(&e))?;
        let mut libraries = self.libraries(setup);
        for raw in loaded.index.libraries() {
            let path = plain_text(raw);
            if !libraries.iter().any(|l| same_path(l, &path)) {
                libraries.push(path);
            }
        }
        let products = loaded
            .index
            .products()
            .iter()
            .map(|p| IndexedHere {
                library: plain_text(&p.library),
                product: p.product.clone(),
                build: p.build.clone(),
            })
            .collect();
        Ok((libraries, products))
    }

    /// Settings' list of Libraries.
    pub fn library_folders(&self) -> Result<Vec<LibraryInfo>, UiError> {
        let setup = self.setup()?;
        let (libraries, products) = self.known_libraries(setup)?;
        let default = self.default_library(setup);
        let machine = self.machine(setup);
        let fs = OsFs;
        Ok(libraries
            .iter()
            .map(|library| {
                let opened = fs.open_path(library);
                let available = opened.is_ok();
                let free_bytes = opened.ok().and_then(|dir| fs.free_space(&dir).ok());
                let here: Vec<&IndexedHere> = products
                    .iter()
                    .filter(|p| same_path(&p.library, library))
                    .collect();
                let used_bytes = if available {
                    here.iter()
                        .filter_map(|p| machine.build_size(library, &p.product, &p.build).ok())
                        .fold(0u64, u64::saturating_add)
                } else {
                    0
                };
                LibraryInfo {
                    path: display(library),
                    is_default: same_path(library, &default),
                    is_machine: same_path(library, &setup.library),
                    available,
                    free_bytes,
                    used_bytes,
                    products: here.iter().map(|p| p.product.to_string()).collect(),
                }
            })
            .collect())
    }

    /// Adds the Library the player typed: checked as text like a folder in
    /// "Install to", created if missing, then registered in the Hub index
    /// and in the player's settings. Returns the new list.
    pub fn add_library(&self, raw: &str) -> Result<Vec<LibraryInfo>, UiError> {
        let setup = self.setup()?;
        let (known, _) = self.known_libraries(setup)?;
        let path = check_library(raw, setup, &known)?;
        if known.iter().any(|l| same_path(l, &path)) {
            return Err(UiError::new(
                ErrorKind::Folder,
                "That folder is already one of your Libraries.",
            ));
        }
        create_library(&path)?;
        self.machine(setup)
            .add_library(&path)
            .map_err(|e| library_error(&e))?;
        self.remember_library(&path);
        self.library_folders()
    }

    /// Makes one of the player's Libraries the default for new installs.
    pub fn set_default_library(&self, raw: &str) -> Result<Vec<LibraryInfo>, UiError> {
        let setup = self.setup()?;
        let library = self.listed(setup, raw)?;
        OsFs.open_path(&library).map_err(|e| folder_error(&e))?;
        self.remember_library(&library);
        let chosen = (!same_path(&library, &setup.library)).then_some(library);
        self.save_settings(|s| s.default_library = chosen);
        self.library_folders()
    }

    /// The listed Library `raw` names, opened from the volume root so a link
    /// is refused, by its canonical path: what File Explorer is shown.
    pub fn library_to_open(&self, raw: &str) -> Result<PathBuf, UiError> {
        let setup = self.setup()?;
        let library = self.listed(setup, raw)?;
        let fs = OsFs;
        let dir = fs.open_path(&library).map_err(|e| folder_error(&e))?;
        fs.path_of(&dir)
            .map(|p| plain_text(&p.to_string_lossy()))
            .map_err(|e| folder_error(&e))
    }

    fn listed(&self, setup: &Setup, raw: &str) -> Result<PathBuf, UiError> {
        let (known, _) = self.known_libraries(setup)?;
        known
            .into_iter()
            .find(|l| same_path(l, Path::new(raw.trim())))
            .ok_or_else(|| UiError::new(ErrorKind::Folder, NOT_LISTED))
    }

    fn remember_library(&self, library: &Path) {
        let setup_library = self.setup().ok().map(|s| s.library.clone());
        self.save_settings(|s| {
            let is_machine = setup_library
                .as_deref()
                .is_some_and(|m| same_path(m, library));
            if !is_machine && !s.libraries.iter().any(|l| same_path(l, library)) {
                s.libraries.push(library.to_owned());
            }
        });
    }

    // ---- Downloads ----

    pub fn download_prefs(&self) -> DownloadPrefs {
        let settings = self.settings();
        DownloadPrefs {
            auto_update: settings.default_auto_update.unwrap_or(true),
            limit: settings.download_limit,
        }
    }

    /// Stores the Downloads choices. A limit applies to running downloads
    /// from their next object on.
    pub fn set_download_prefs(&self, prefs: DownloadPrefs) -> Result<DownloadPrefs, UiError> {
        if let Some(limit) = prefs.limit
            && !(MIN_LIMIT..=MAX_LIMIT).contains(&limit)
        {
            return Err(UiError::new(
                ErrorKind::Other,
                "Choose a speed limit between 0.0625 MB/s and 10,240 MB/s, or turn the limit off.",
            ));
        }
        self.save_settings(|s| {
            s.default_auto_update = Some(prefs.auto_update);
            s.download_limit = prefs.limit;
        });
        self.limit
            .store(prefs.limit.unwrap_or(0), Ordering::Relaxed);
        Ok(self.download_prefs())
    }
}

struct IndexedHere {
    library: PathBuf,
    product: hub_engine::id::ProductId,
    build: BuildId,
}

fn folder_error(e: &FsError) -> UiError {
    match e {
        FsError::Unsafe => UiError::new(ErrorKind::Folder, UNSAFE),
        FsError::NotFound => UiError::new(
            ErrorKind::Folder,
            "That Library's folder or drive isn't available. Connect the drive, then try again.",
        ),
        other => {
            UiError::new(ErrorKind::Folder, "BuildMed Hub can't open that folder.").with(other)
        }
    }
}

fn library_error(e: &hub_engine::install::InstallError) -> UiError {
    match e {
        hub_engine::install::InstallError::Unsafe { .. } => {
            UiError::new(ErrorKind::Folder, UNSAFE).with(e)
        }
        _ => install_error(e),
    }
}
