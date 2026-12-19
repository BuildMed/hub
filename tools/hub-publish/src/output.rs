//! The output folder: the objects the hub downloads, under the keys the
//! engine's sources read (docs/decisions.md, "Object keys"), so the folder can
//! serve as a download source as it is.
//!
//! ```text
//! chunks/<decoded BLAKE3>                 immutable, first encoding kept
//! descriptors/<BLAKE3 of the bytes>       immutable
//! releases/<product>/<channel>/<os>-<arch>/release.json   the current release record
//! releases/<product>/<channel>/<os>-<arch>/release.sig    its signature
//! ```
//!
//! Stored objects are never overwritten (ADR 0002, "Stored objects are
//! immutable"). A chunk already in the folder keeps its codec and encoded
//! length, after a check that it really decodes to the chunk. The release
//! record is the only thing replaced, and only by a higher position.

use std::fs::{self, File, OpenOptions};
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

    /// The folder holding the current release record of one track.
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
                let codec = classify(&existing, chunk)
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

/// How an existing object encodes `chunk`, or `None` if it doesn't. Raw when
/// it is the chunk's own bytes; otherwise it must be one zstd frame that
/// decodes to them.
fn classify(existing: &[u8], chunk: &[u8]) -> Option<Codec> {
    if existing == chunk {
        return Some(Codec::Raw);
    }
    encode::decode(Codec::Zstd, existing, chunk.len())
        .ok()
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

/// Creates `path` with `bytes`, failing if it exists. A partly written file
/// is removed, so a stored object is always whole.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}

/// Replaces `path` with `bytes` through a temporary file beside it.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().expect("a file in a folder");
    fs::create_dir_all(dir)?;
    let name = path.file_name().expect("a file name").to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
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
        let frame = encode::encode(&text).unwrap();
        assert_eq!(frame.codec, Codec::Zstd);
        assert_eq!(classify(&frame.bytes, &text), Some(Codec::Zstd));
        assert_eq!(classify(&text, &text), Some(Codec::Raw));
        assert_eq!(classify(&text[1..], &text), None);
        let other = encode::encode(&vec![b'b'; 300_000]).unwrap();
        assert_eq!(classify(&other.bytes, &text), None);
        let two_frames = [frame.bytes.clone(), frame.bytes.clone()].concat();
        assert_eq!(classify(&two_frames, &[text.clone(), text].concat()), None);
    }
}
