//! A [`TrustStore`] on plain files, for macOS, Linux and tests. Windows needs
//! ADR 0004's safe path handling (handle-relative opens, no reparse points,
//! owner checks), so it gets its own store behind the same trait.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use super::TrustStore;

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
    pub fn new(machine: impl Into<PathBuf>, user: impl Into<PathBuf>) -> Self {
        Self {
            machine: machine.into(),
            user: user.into(),
        }
    }
}

fn read_if_present(path: PathBuf) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl TrustStore for FileTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        read_if_present(self.machine.join(ANCHOR_FILE))
    }

    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        read_if_present(self.user.join(CHECKPOINT_FILE))
    }

    /// Writes a temporary file beside the checkpoint, flushes it to disk, then
    /// renames it over the checkpoint, so a crash leaves the old or the new one.
    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.user)?;
        let temp = self.user.join(format!("{CHECKPOINT_FILE}.tmp"));
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, self.user.join(CHECKPOINT_FILE))?;
        fs::File::open(&self.user)?.sync_all()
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
        assert_eq!(store.read_checkpoint().unwrap(), None);
        store.replace_checkpoint(b"first, and longer").unwrap();
        store.replace_checkpoint(b"second").unwrap();
        assert_eq!(store.read_checkpoint().unwrap().unwrap(), b"second");
        assert!(!root.join("user").join("checkpoint.json.tmp").exists());
        fs::create_dir_all(root.join("machine")).unwrap();
        fs::write(root.join("machine").join(ANCHOR_FILE), b"anchor").unwrap();
        assert_eq!(store.read_anchor().unwrap().unwrap(), b"anchor");
        fs::remove_dir_all(&root).unwrap();
    }
}
