//! Plain files for development configurations, macOS, Linux and tests.
//! The built-in Windows configuration uses WindowsTrustStore.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{LockedCheckpoint, TrustStore};

/// The anchor's file name inside the machine `trust` folder.
pub const ANCHOR_FILE: &str = "anchor.json";
/// The checkpoint's file name inside the user's `trust` folder.
pub const CHECKPOINT_FILE: &str = "checkpoint.json";

/// Trust state in two folders: the machine's (read only) and the user's.
#[derive(Debug, Clone)]
pub struct FileTrustStore {
    machine: PathBuf,
    user: PathBuf,
}

impl FileTrustStore {
    pub fn checkpoint_dir(&self) -> &Path {
        &self.user
    }

    pub fn new(machine: impl Into<PathBuf>, user: impl Into<PathBuf>) -> Self {
        Self {
            machine: machine.into(),
            user: user.into(),
        }
    }
}

fn read_if_present(path: PathBuf) -> io::Result<Option<Vec<u8>>> {
    match fs::File::open(path) {
        Ok(file) => super::read_bounded(file).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl TrustStore for FileTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        read_if_present(self.machine.join(ANCHOR_FILE))
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        fs::create_dir_all(&self.user)?;
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.user.join("checkpoint.lock"))?;
        super::lock_checkpoint_file(&lock, super::LOCK_WAIT)?;
        Ok(Box::new(Guard {
            user: &self.user,
            _lock: lock,
        }))
    }
}

struct Guard<'a> {
    user: &'a std::path::Path,
    _lock: fs::File,
}

impl LockedCheckpoint for Guard<'_> {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        read_if_present(self.user.join(CHECKPOINT_FILE))
    }

    /// Writes a temporary file beside the checkpoint, flushes it to disk, then
    /// renames it over the checkpoint, so a crash leaves the old or the new one.
    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        // A fresh, exclusively created name per write, so two writers never
        // share a temporary file that one of them has already renamed.
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let temp = self.user.join(format!(
            "{CHECKPOINT_FILE}.{}.{nanos}.{}.tmp",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, self.user.join(CHECKPOINT_FILE))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
        #[cfg(not(windows))]
        fs::File::open(self.user)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_files_read_as_none_and_the_checkpoint_is_replaced_whole() {
        let root = std::env::temp_dir().join(format!("hub-engine-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = FileTrustStore::new(root.join("machine"), root.join("user"));
        assert_eq!(store.read_anchor().unwrap(), None);
        let guard = store.lock_checkpoint().unwrap();
        assert_eq!(guard.read_checkpoint().unwrap(), None);
        guard.replace_checkpoint(b"first, and longer").unwrap();
        guard.replace_checkpoint(b"second").unwrap();
        assert_eq!(guard.read_checkpoint().unwrap().unwrap(), b"second");
        let mut names: Vec<_> = fs::read_dir(root.join("user"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["checkpoint.json", "checkpoint.lock"]);
        fs::create_dir_all(root.join("machine")).unwrap();
        fs::write(root.join("machine").join(ANCHOR_FILE), b"anchor").unwrap();
        assert_eq!(store.read_anchor().unwrap().unwrap(), b"anchor");
        drop(guard);
        fs::remove_dir_all(&root).unwrap();
    }
}
