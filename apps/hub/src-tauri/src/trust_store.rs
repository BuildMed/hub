//! Only an explicit development config uses a plain folder for both files.
//! Built-in Windows installs always use the engine's protected machine path.

use std::io;
use std::path::{Path, PathBuf};

use hub_engine::trust::{LockedCheckpoint, TrustStore};

#[derive(Debug, Clone)]
pub enum HubTrustStore {
    #[cfg(windows)]
    Windows(hub_engine::trust::WindowsTrustStore),
    Development(PathBuf),
}

impl HubTrustStore {
    #[cfg(windows)]
    pub fn built_in() -> Option<Self> {
        hub_engine::trust::WindowsTrustStore::new()
            .ok()
            .map(Self::Windows)
    }

    #[cfg(not(windows))]
    pub fn built_in() -> Option<Self> {
        None
    }

    pub fn checkpoint_dir(&self) -> PathBuf {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.checkpoint_dir(),
            Self::Development(dir) => dir.clone(),
        }
    }
}

impl TrustStore for HubTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.read_anchor(),
            Self::Development(dir) => read(dir, "anchor.json"),
        }
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        match self {
            #[cfg(windows)]
            Self::Windows(store) => store.lock_checkpoint(),
            Self::Development(dir) => {
                let lock = std::fs::File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(dir.join("checkpoint.lock"))?;
                lock.lock()?;
                Ok(Box::new(DevGuard { dir, _lock: lock }))
            }
        }
    }
}

struct DevGuard<'a> {
    dir: &'a Path,
    _lock: std::fs::File,
}

const MAX_LEN: u64 = 4 * 1024 * 1024;

fn read(dir: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let file = match std::fs::File::open(dir.join(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_LEN + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_LEN {
        return Err(io::Error::other(format!("{name} is over 4 MiB")));
    }
    Ok(Some(bytes))
}

impl LockedCheckpoint for DevGuard<'_> {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        read(self.dir, "checkpoint.json")
    }

    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        // A name of its own and `create_new`, so two writers never share a
        // temporary file and nothing is written through an existing one.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = self
            .dir
            .join(format!("checkpoint.json.{}-{n}.new", std::process::id()));
        let mut file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, self.dir.join("checkpoint.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checkpoint_is_replaced_whole() {
        let dir = std::env::temp_dir().join(format!("hub-dev-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = HubTrustStore::Development(dir.clone());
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
        let store = HubTrustStore::Development(dir.clone());
        assert_eq!(store.read_anchor().unwrap().unwrap(), b"planted");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
