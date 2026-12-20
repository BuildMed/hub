//! Only an explicit development config uses a plain folder for both files.
//! Built-in Windows installs always use the engine's protected machine path.

use std::io;
use std::path::PathBuf;

use hub_engine::trust::{LockedCheckpoint, TrustStore, files::FileTrustStore};

#[derive(Debug, Clone)]
pub enum HubTrustStore {
    #[cfg(windows)]
    Windows(hub_engine::trust::WindowsTrustStore),
    Development(FileTrustStore),
}

impl HubTrustStore {
    #[cfg(windows)]
    pub fn built_in() -> Result<Self, String> {
        hub_engine::trust::WindowsTrustStore::new()
            .map(Self::Windows)
            .map_err(|e| format!("Windows couldn't locate the trust folders: {e}"))
    }

    #[cfg(not(windows))]
    pub fn built_in() -> Result<Self, String> {
        Err(crate::config::NOT_SET_UP.to_owned())
    }

    pub fn development(dir: PathBuf) -> Self {
        Self::Development(FileTrustStore::new(dir.clone(), dir))
    }

    pub fn checkpoint_dir(&self) -> PathBuf {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.checkpoint_dir(),
            Self::Development(store) => store.checkpoint_dir().to_owned(),
        }
    }
}

impl TrustStore for HubTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.read_anchor(),
            Self::Development(store) => store.read_anchor(),
        }
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.lock_checkpoint(),
            Self::Development(store) => store.lock_checkpoint(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checkpoint_is_replaced_whole() {
        let dir = std::env::temp_dir().join(format!("hub-dev-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = HubTrustStore::development(dir.clone());
        assert_eq!(store.read_anchor().unwrap(), None);
        let guard = store.lock_checkpoint().unwrap();
        assert_eq!(guard.read_checkpoint().unwrap(), None);
        guard.replace_checkpoint(b"one").unwrap();
        guard.replace_checkpoint(b"two").unwrap();
        assert_eq!(guard.read_checkpoint().unwrap().unwrap(), b"two");
        drop(guard);
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref().unwrap().file_name() != "checkpoint.json"
                    && e.as_ref().unwrap().file_name() != "checkpoint.lock"
            })
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn development_reads_its_own_anchor() {
        let dir = std::env::temp_dir().join(format!("hub-dev-anchor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("anchor.json"), b"planted").unwrap();
        let store = HubTrustStore::development(dir.clone());
        assert_eq!(store.read_anchor().unwrap().unwrap(), b"planted");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
