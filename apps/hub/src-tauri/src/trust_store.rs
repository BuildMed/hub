//! A plain-file trust store (#18, #19).
//!
//! The engine keeps its trust state through `TrustStore`. Windows' real
//! store, with safe path handling and ACL checks, is #54. Until then this
//! store reads and replaces `checkpoint.json` in one folder: the development
//! config's, or this user's `%LOCALAPPDATA%\org.buildmed.hub\trust` in the
//! built-in setup. It reads `anchor.json` there only when told to (a
//! development config): the built-in setup reads no machine anchor until #54
//! can check that Administrators or SYSTEM own it.

use std::io;
use std::path::PathBuf;

use hub_engine::trust::TrustStore;

/// The most a trust file may hold (ADR 0005's 4 MiB limit).
const MAX_LEN: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DevTrustStore {
    dir: PathBuf,
    anchor: bool,
}

impl DevTrustStore {
    /// A store in `dir` that reads its `anchor.json`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            anchor: true,
        }
    }

    /// Whether `anchor.json` is read; when not, there is no anchor.
    pub fn with_anchor(mut self, anchor: bool) -> Self {
        self.anchor = anchor;
        self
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
        if !self.anchor {
            return Ok(None);
        }
        self.read("anchor.json")
    }

    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        self.read("checkpoint.json")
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
        let store = DevTrustStore::new(&dir);
        assert_eq!(store.read_anchor().unwrap(), None);
        assert_eq!(store.read_checkpoint().unwrap(), None);
        store.replace_checkpoint(b"one").unwrap();
        store.replace_checkpoint(b"two").unwrap();
        assert_eq!(store.read_checkpoint().unwrap().unwrap(), b"two");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name() != "checkpoint.json")
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_anchor_is_read_only_when_asked() {
        let dir = std::env::temp_dir().join(format!("hub-dev-anchor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("anchor.json"), b"planted").unwrap();
        let store = DevTrustStore::new(&dir);
        assert_eq!(store.read_anchor().unwrap().unwrap(), b"planted");
        let store = store.with_anchor(false);
        assert_eq!(store.read_anchor().unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
