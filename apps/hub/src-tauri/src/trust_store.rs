//! A plain-file trust store for development builds (#18).
//!
//! The engine keeps its trust state through `TrustStore`. Windows' real
//! store, with the known-folder paths, safe path handling and ACL checks, is
//! #54; until then the development config names a folder, and this store
//! reads `anchor.json` (if present) and reads and replaces `checkpoint.json`
//! in it. Release builds never use it: they have no setup to install with
//! (`config::NOT_SET_UP`).

use std::io;
use std::path::PathBuf;

use hub_engine::trust::TrustStore;

/// The most a trust file may hold (ADR 0005's 4 MiB limit).
const MAX_LEN: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DevTrustStore {
    dir: PathBuf,
}

impl DevTrustStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        use std::io::Read;
        let file = match std::fs::File::open(self.dir.join(name)) {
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
}

impl TrustStore for DevTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        self.read("anchor.json")
    }

    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        self.read("checkpoint.json")
    }

    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let temp = self.dir.join("checkpoint.json.new");
        let mut file = std::fs::File::create(&temp)?;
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
        let store = DevTrustStore::new(&dir);
        assert_eq!(store.read_anchor().unwrap(), None);
        assert_eq!(store.read_checkpoint().unwrap(), None);
        store.replace_checkpoint(b"one").unwrap();
        store.replace_checkpoint(b"two").unwrap();
        assert_eq!(store.read_checkpoint().unwrap().unwrap(), b"two");
        assert!(!dir.join("checkpoint.json.new").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
