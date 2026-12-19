//! Keeping the tester key (#14; ADR 0003, "Where the tester key lives").
//!
//! A tester pastes their key once. The engine checks its format and keeps it
//! in the OS credential store, per user; the webview only ever learns whether
//! a key is set. The download source gets it from [`TesterKeys::current`] as
//! the redacting [`TesterKey`] (#11).
//!
//! The store is a seam, [`KeyStore`]:
//! - **Windows:** [`CredentialManager`], a generic credential in the user's
//!   Windows Credential Manager, kept on this PC only (it doesn't roam). It
//!   needs no administrator rights.
//! - **macOS and Linux:** not in scope yet (milestone 1 is Windows only).
//!   [`os_store`] returns [`StoreError::Unsupported`] there. The Keychain and
//!   the Secret Service go behind the same trait when they are in scope.
//! - **Tests:** [`MemoryStore`], on every OS.
//!
//! Nothing here logs, formats or returns the key: errors carry only a fixed
//! message and, for the OS store, the Win32 error code.

#[cfg(windows)]
mod windows;

use std::sync::Mutex;

use thiserror::Error;

pub use crate::download::{InvalidTesterKey, TesterKey};
#[cfg(windows)]
pub use windows::{CredentialManager, TARGET as CREDENTIAL_TARGET};

/// Where the key is kept. Each call reads or writes the store directly, so
/// a key removed outside the hub (in Credential Manager) is noticed.
pub trait KeyStore: Send + Sync {
    /// The stored key, or `None` if none is stored.
    fn load(&self) -> Result<Option<TesterKey>, StoreError>;
    /// Stores `key`, replacing any key already stored.
    fn save(&self, key: &TesterKey) -> Result<(), StoreError>;
    /// Removes the stored key. Removing when none is stored succeeds.
    fn delete(&self) -> Result<(), StoreError>;
}

/// The store failed. No variant holds or prints the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StoreError {
    /// This OS has no credential store support yet.
    #[error("keeping a tester key isn't supported on this operating system yet")]
    Unsupported,
    /// The OS store refused or failed an operation.
    #[error("Windows Credential Manager couldn't {op} the tester key (error {code})")]
    Os { op: StoreOp, code: u32 },
    /// Something is stored under the hub's name, but it isn't a tester key.
    #[error("the stored tester key is damaged; remove it and paste the key again")]
    Corrupt,
}

/// Which store operation failed, for [`StoreError::Os`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOp {
    Read,
    Save,
    Remove,
}

impl std::fmt::Display for StoreOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Read => "read",
            Self::Save => "save",
            Self::Remove => "remove",
        })
    }
}

/// Setting a key failed. No variant holds or prints the pasted text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SetKeyError {
    /// The pasted text isn't a tester key; nothing was stored.
    #[error(
        "that isn't a BuildMed tester key: a key starts with bmhub_tk_ followed by 43 letters, digits, - or _"
    )]
    Malformed,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<InvalidTesterKey> for SetKeyError {
    fn from(_: InvalidTesterKey) -> Self {
        Self::Malformed
    }
}

/// The store this OS uses: Windows Credential Manager on Windows, and
/// [`StoreError::Unsupported`] elsewhere for now.
pub fn os_store() -> Result<Box<dyn KeyStore>, StoreError> {
    #[cfg(windows)]
    {
        Ok(Box::new(CredentialManager::new()))
    }
    #[cfg(not(windows))]
    {
        Err(StoreError::Unsupported)
    }
}

/// What the hub does with the tester key: set (or replace), remove, ask
/// whether one is set, and hand the download source the key itself.
pub struct TesterKeys<S> {
    store: S,
}

impl<S: KeyStore> TesterKeys<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }

    /// Checks `pasted` and stores it, replacing any key already set.
    /// Surrounding whitespace (a trailing newline from a copy) is ignored.
    /// A malformed paste changes nothing.
    pub fn set(&self, pasted: String) -> Result<(), SetKeyError> {
        let trimmed = pasted.trim();
        let key = if trimmed.len() == pasted.len() {
            TesterKey::parse(pasted)?
        } else {
            TesterKey::parse(trimmed.to_owned())?
        };
        self.store.save(&key)?;
        log::info!("tester key saved");
        Ok(())
    }

    /// Removes the key. Removing when none is set succeeds.
    pub fn remove(&self) -> Result<(), StoreError> {
        self.store.delete()?;
        log::info!("tester key removed");
        Ok(())
    }

    /// Whether a key is set. All the UI ever learns about the key.
    pub fn is_set(&self) -> Result<bool, StoreError> {
        Ok(self.store.load()?.is_some())
    }

    /// The key, for the download source (`WorkerSource::new`) only.
    pub fn current(&self) -> Result<Option<TesterKey>, StoreError> {
        self.store.load()
    }
}

impl<S: KeyStore + ?Sized> KeyStore for Box<S> {
    fn load(&self) -> Result<Option<TesterKey>, StoreError> {
        (**self).load()
    }
    fn save(&self, key: &TesterKey) -> Result<(), StoreError> {
        (**self).save(key)
    }
    fn delete(&self) -> Result<(), StoreError> {
        (**self).delete()
    }
}

/// An in-memory store for tests, on every OS. [`MemoryStore::failing`]
/// makes every operation fail, to test error paths.
#[derive(Default)]
pub struct MemoryStore {
    key: Mutex<Option<TesterKey>>,
    fail: Option<StoreError>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// A store whose every operation fails with `error`.
    pub fn failing(error: StoreError) -> Self {
        Self {
            key: Mutex::new(None),
            fail: Some(error),
        }
    }

    fn slot(&self) -> Result<std::sync::MutexGuard<'_, Option<TesterKey>>, StoreError> {
        if let Some(error) = self.fail {
            return Err(error);
        }
        Ok(self
            .key
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

impl KeyStore for MemoryStore {
    fn load(&self) -> Result<Option<TesterKey>, StoreError> {
        Ok(self.slot()?.clone())
    }
    fn save(&self, key: &TesterKey) -> Result<(), StoreError> {
        *self.slot()? = Some(key.clone());
        Ok(())
    }
    fn delete(&self) -> Result<(), StoreError> {
        *self.slot()? = None;
        Ok(())
    }
}
