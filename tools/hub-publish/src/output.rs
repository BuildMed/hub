//! The output folder: the objects the hub downloads, under the keys the
//! engine's sources read (docs/decisions.md, "Object keys"), so the folder can
//! serve as a download source as it is.
//!
//! ```text
//! chunks/<decoded BLAKE3>                 immutable, first encoding kept
//! descriptors/<BLAKE3 of the bytes>       immutable
//! releases/<product>/<channel>/<os>-<arch>/release.json   the current release record
//! releases/<product>/<channel>/<os>-<arch>/release.sig    its signature
//! releases/<product>/<channel>/<os>-<arch>/history/<epoch>-<sequence>.json and .sig
//!                                                          every record published, immutable
//! ```
//!
//! Stored objects are never overwritten (ADR 0002, "Stored objects are
//! immutable"), and each is written to a temporary file first, so an
//! interrupted run never leaves a partial object under its key. A chunk
//! already in the folder keeps its codec and encoded length once the engine's
//! own staging check accepts it as this chunk. The current record and its
//! signature are the only files replaced, by one publisher at a time (a lock
//! per track), and a pair left half-replaced is completed from the history.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use hub_engine::descriptor::Codec;
use hub_engine::record::{Arch, Os};

use crate::encode::{self, Stored};

/// A chunk as the descriptor names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredChunk {
    pub codec: Codec,
    pub encoded_length: u64,
    /// Whether this run wrote the object, rather than finding it stored.
    pub written: bool,
}

/// The output folder.
#[derive(Debug, Clone)]
pub struct Output {
    root: PathBuf,
}

impl Output {
    /// The folder at `root`, created if it doesn't exist.
    pub fn create(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root.join("chunks"))?;
        fs::create_dir_all(root.join("descriptors"))?;
        Ok(Self {
            root: root.to_owned(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn chunk_path(&self, digest: &blake3::Hash) -> PathBuf {
        self.root.join("chunks").join(digest.to_hex().as_str())
    }

    pub fn descriptor_path(&self, digest: &blake3::Hash) -> PathBuf {
        self.root.join("descriptors").join(digest.to_hex().as_str())
    }

    /// The folder holding one track's release records.
    pub fn release_dir(&self, product: &str, channel: &str, os: Os, arch: Arch) -> PathBuf {
        self.root
            .join("releases")
            .join(product)
            .join(channel)
            .join(format!("{}-{}", json_name(&os), json_name(&arch)))
    }

    /// Stores `chunk`, whose decoded digest is `digest`, unless an object is
    /// already stored under that key; then that object's encoding is used,
    /// once it is shown to decode to exactly this chunk.
    pub fn put_chunk(&self, digest: &blake3::Hash, chunk: &[u8]) -> io::Result<StoredChunk> {
        let path = self.chunk_path(digest);
        match fs::read(&path) {
            Ok(existing) => {
                let codec = classify(&existing, digest, chunk)
                    .ok_or_else(|| corrupt(&path, "doesn't decode to the chunk it is named for"))?;
                Ok(StoredChunk {
                    codec,
                    encoded_length: existing.len() as u64,
                    written: false,
                })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let Stored { codec, bytes } = encode::encode(chunk)?;
                write_new(&path, &bytes)?;
                Ok(StoredChunk {
                    codec,
                    encoded_length: bytes.len() as u64,
                    written: true,
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Stores a build descriptor under its digest. One already stored must
    /// have the same bytes, which its digest all but guarantees.
    pub fn put_descriptor(&self, bytes: &[u8]) -> io::Result<blake3::Hash> {
        let digest = blake3::hash(bytes);
        let path = self.descriptor_path(&digest);
        match fs::read(&path) {
            Ok(existing) if existing == bytes => Ok(digest),
            Ok(_) => Err(corrupt(
                &path,
                "differs from the descriptor it is named for",
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                write_new(&path, bytes)?;
                Ok(digest)
            }
            Err(e) => Err(e),
        }
    }
}

/// How an existing object encodes `chunk`, or `None` if the hub's staging
/// check would refuse it as this chunk: raw when it is the chunk's own bytes,
/// otherwise a zstd frame the engine's `decode_chunk` accepts.
fn classify(existing: &[u8], digest: &blake3::Hash, chunk: &[u8]) -> Option<Codec> {
    if existing == chunk {
        return Some(Codec::Raw);
    }
    encode::decode(Codec::Zstd, existing, chunk.len(), digest)
        .filter(|decoded| decoded == chunk)
        .map(|_| Codec::Zstd)
}

fn corrupt(path: &Path, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{} {what}; it is never overwritten, so check it and delete it by hand",
            path.display()
        ),
    )
}

/// Creates `path` with `bytes`, failing if it exists. The bytes are written
/// and synced to a temporary file beside it, then linked into place, which
/// fails rather than replace an existing file. So an interrupted run never
/// leaves a partial object under its key.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = write_temp(path, bytes)?;
    let linked = fs::hard_link(&temp, path);
    let _ = fs::remove_file(&temp);
    linked
}

/// Writes and syncs `bytes` to a new temporary file beside `path`.
fn write_temp(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let dir = path.parent().expect("a file in a folder");
    let name = path.file_name().expect("a file name").to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    match result {
        Ok(()) => Ok(temp),
        Err(e) => {
            let _ = fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// Replaces `path` with `bytes` through a temporary file beside it.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = write_temp(path, bytes)?;
    let renamed = fs::rename(&temp, path);
    if renamed.is_err() {
        let _ = fs::remove_file(&temp);
    }
    renamed
}

/// A record's bytes and its signature's bytes.
type Pair = (Vec<u8>, Vec<u8>);

/// One track's release records, held by one publisher at a time. The lock is
/// a file created exclusively and removed when this is dropped; a crash can
/// leave it behind, and the error then says which file to delete.
#[derive(Debug)]
pub struct TrackLock {
    dir: PathBuf,
    lock: PathBuf,
}

impl TrackLock {
    pub fn acquire(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir.join("history"))?;
        let lock = dir.join(".publish.lock");
        match OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "another publish to this track is running, or one was interrupted; \
                         if none is running, delete {}",
                        lock.display()
                    ),
                ));
            }
            Err(e) => return Err(e),
        }
        Ok(Self {
            dir: dir.to_owned(),
            lock,
        })
    }

    pub fn record_path(&self) -> PathBuf {
        self.dir.join("release.json")
    }

    pub fn signature_path(&self) -> PathBuf {
        self.dir.join("release.sig")
    }

    /// Every published pair, by `<epoch>-<sequence>`.
    fn history(&self) -> io::Result<BTreeMap<String, Pair>> {
        let mut out = BTreeMap::new();
        for entry in fs::read_dir(self.dir.join("history"))? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if let Some(stem) = name.strip_suffix(".json") {
                let sig = fs::read(path.with_extension("sig"))?;
                out.insert(stem.to_owned(), (fs::read(&path)?, sig));
            }
        }
        Ok(out)
    }

    /// The current record, after completing a replacement an earlier run left
    /// half done: the current pair must be a published pair, or its signature
    /// must be (the record wasn't replaced yet), or its record must be (the
    /// signature wasn't).
    pub fn current(&self) -> io::Result<Option<Vec<u8>>> {
        let read = |path: PathBuf| match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        let (record, signature) = (read(self.record_path())?, read(self.signature_path())?);
        if record.is_none() && signature.is_none() {
            return Ok(None);
        }
        let history = self.history()?;
        // An exact pair first, then the signature (installed first, so it
        // names the newer release), and only then the record.
        let pairs = || history.values();
        if let Some((json, _)) =
            pairs().find(|(j, s)| record.as_ref() == Some(j) && signature.as_ref() == Some(s))
        {
            return Ok(Some(json.clone()));
        }
        if let Some((json, _)) = pairs().find(|(_, s)| signature.as_ref() == Some(s)) {
            replace(&self.record_path(), json)?;
            return Ok(Some(json.clone()));
        }
        if let Some((json, sig)) = pairs().find(|(j, _)| record.as_ref() == Some(j)) {
            replace(&self.signature_path(), sig)?;
            return Ok(Some(json.clone()));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} and its signature match no record in history/; check them by hand",
                self.record_path().display()
            ),
        ))
    }

    /// Publishes a record and its signature as `<epoch>-<sequence>`: first
    /// into the history (immutable), then the signature, then the record.
    pub fn install(&self, name: &str, record: &[u8], signature: &[u8]) -> io::Result<()> {
        let history = self.dir.join("history");
        for (path, bytes) in [
            (history.join(format!("{name}.sig")), signature),
            (history.join(format!("{name}.json")), record),
        ] {
            match fs::read(&path) {
                Ok(existing) if existing == bytes => {}
                Ok(_) => return Err(corrupt(&path, "already holds another release")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => write_new(&path, bytes)?,
                Err(e) => return Err(e),
            }
        }
        replace(&self.signature_path(), signature)?;
        replace(&self.record_path(), record)
    }
}

impl Drop for TrackLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock);
    }
}

/// The lowercase name the record uses for an OS or architecture.
fn json_name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        _ => unreachable!("a unit variant serialises as a string"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_raw_and_zstd_objects_and_refuses_others() {
        let text = vec![b'a'; 300_000];
        let digest = blake3::hash(&text);
        let frame = encode::encode(&text).unwrap();
        assert_eq!(frame.codec, Codec::Zstd);
        assert_eq!(classify(&frame.bytes, &digest, &text), Some(Codec::Zstd));
        assert_eq!(classify(&text, &digest, &text), Some(Codec::Raw));
        assert_eq!(classify(&text[1..], &digest, &text), None);
        let other = encode::encode(&vec![b'b'; 300_000]).unwrap();
        assert_eq!(classify(&other.bytes, &digest, &text), None);
        let double = [text.clone(), text.clone()].concat();
        let two_frames = [frame.bytes.clone(), frame.bytes].concat();
        assert_eq!(classify(&two_frames, &blake3::hash(&double), &double), None);
    }

    fn temp(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hub-publish-output-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_one_publisher_holds_a_track() {
        let dir = temp("lock");
        let first = TrackLock::acquire(&dir).unwrap();
        let err = TrackLock::acquire(&dir).unwrap_err();
        assert!(err.to_string().contains(".publish.lock"), "{err}");
        drop(first);
        TrackLock::acquire(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_half_replaced_pair_is_completed_from_the_history() {
        let dir = temp("pair");
        let lock = TrackLock::acquire(&dir).unwrap();
        lock.install("1-1", b"record 1", b"sig 1").unwrap();
        lock.install("1-2", b"record 2", b"sig 2").unwrap();
        assert_eq!(lock.current().unwrap().as_deref(), Some(&b"record 2"[..]));

        // Interrupted after the signature: the record is still the old one.
        // The newer signature wins, never the older record.
        fs::write(lock.record_path(), b"record 1").unwrap();
        assert_eq!(lock.current().unwrap().as_deref(), Some(&b"record 2"[..]));
        assert_eq!(fs::read(lock.record_path()).unwrap(), b"record 2");

        // A pair that matches nothing published is an error, not a guess.
        fs::write(lock.record_path(), b"forged").unwrap();
        fs::write(lock.signature_path(), b"forged").unwrap();
        assert!(lock.current().is_err());
        drop(lock);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_new_never_replaces_and_leaves_no_temporary_file() {
        let dir = temp("new");
        let path = dir.join("object");
        write_new(&path, b"first").unwrap();
        assert!(write_new(&path, b"second").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
