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
//!
//! Nothing in the folder is trusted for being there. Every object and history
//! file must be a regular file, not a link, and each history pair must hold a
//! record for this track at the position its name gives, with a release
//! signature naming the record's key (#75).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use ct_codecs::{Base64, Decoder};
use hub_engine::descriptor::Codec;
use hub_engine::record::{Arch, KeyId, MAX_RECORD_LEN, Os, Position, ReleaseRecord};
use hub_engine::trust::sig::{self, MAX_SIGNATURE_FILE_LEN, Purpose};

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
    /// The folder at `root`, created if it doesn't exist. Its object folders
    /// must be plain folders, not links or junctions that would send objects
    /// somewhere the location checks never saw.
    pub fn create(root: &Path) -> io::Result<Self> {
        for name in ["chunks", "descriptors", "releases"] {
            fs::create_dir_all(root.join(name))?;
            plain_folder(&root.join(name))?;
        }
        Ok(Self {
            root: root.to_owned(),
        })
    }

    /// Creates a track's folder under `releases/`, refusing any link on the way.
    pub fn track_dir(
        &self,
        product: &str,
        channel: &str,
        os: Os,
        arch: Arch,
    ) -> io::Result<PathBuf> {
        let mut dir = self.root.join("releases");
        let platform = format!("{}-{}", json_name(&os), json_name(&arch));
        for part in [product, channel, platform.as_str(), "history"] {
            dir.push(part);
            fs::create_dir_all(&dir)?;
            plain_folder(&dir)?;
        }
        dir.pop();
        Ok(dir)
    }

    /// Every track folder under `releases/`, with the track its path names,
    /// refusing links and anything else that isn't a track's folder.
    pub fn tracks(&self) -> io::Result<Vec<(PathBuf, Track)>> {
        let subfolders = |dir: &Path| -> io::Result<Vec<(PathBuf, String)>> {
            let mut out = Vec::new();
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                plain_folder(&path)?;
                if !path.is_dir() {
                    return Err(corrupt(
                        &path,
                        "isn't a folder, and only track folders belong here",
                    ));
                }
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| corrupt(&path, "isn't named in Unicode"))?
                    .to_owned();
                out.push((path, name));
            }
            Ok(out)
        };
        let mut out = Vec::new();
        for (product_dir, product) in subfolders(&self.root.join("releases"))? {
            for (channel_dir, channel) in subfolders(&product_dir)? {
                for (dir, platform) in subfolders(&channel_dir)? {
                    let (os, arch) = platform
                        .split_once('-')
                        .and_then(|(os, arch)| Some((from_name(os)?, from_name(arch)?)))
                        .ok_or_else(|| corrupt(&dir, "isn't named <os>-<arch>"))?;
                    out.push((
                        dir,
                        Track {
                            product: product.clone(),
                            channel: channel.clone(),
                            os,
                            arch,
                        },
                    ));
                }
            }
        }
        Ok(out)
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

    /// Stores `chunk`, whose decoded digest is `digest`, unless an object is
    /// already stored under that key; then that object's encoding is used,
    /// once it is shown to decode to exactly this chunk.
    pub fn put_chunk(&self, digest: &blake3::Hash, chunk: &[u8]) -> io::Result<StoredChunk> {
        let path = self.chunk_path(digest);
        // A zstd frame is never much longer than its input.
        let limit = chunk.len() + chunk.len() / 8 + 4096;
        // Twice at most: a second publish to this folder can store it first.
        for _ in 0..2 {
            if let Some(existing) = read_plain(&path, limit)? {
                let codec = classify(&existing, digest, chunk)
                    .ok_or_else(|| corrupt(&path, "doesn't decode to the chunk it is named for"))?;
                return Ok(StoredChunk {
                    codec,
                    encoded_length: existing.len() as u64,
                    written: false,
                });
            }
            let Stored { codec, bytes } = encode::encode(chunk)?;
            match write_new(&path, &bytes) {
                Ok(()) => {
                    return Ok(StoredChunk {
                        codec,
                        encoded_length: bytes.len() as u64,
                        written: true,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(vanishing(&path))
    }

    /// Stores a build descriptor under its digest. One already stored must
    /// have the same bytes, which its digest all but guarantees.
    pub fn put_descriptor(&self, bytes: &[u8]) -> io::Result<blake3::Hash> {
        let digest = blake3::hash(bytes);
        let path = self.descriptor_path(&digest);
        for _ in 0..2 {
            match read_plain(&path, bytes.len())? {
                Some(existing) if existing == bytes => return Ok(digest),
                Some(_) => {
                    return Err(corrupt(
                        &path,
                        "differs from the descriptor it is named for",
                    ));
                }
                None => match write_new(&path, bytes) {
                    Ok(()) => return Ok(digest),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                },
            }
        }
        Err(vanishing(&path))
    }
}

/// How an existing object encodes `chunk`, or `None` if the hub's staging
/// check would refuse it as this chunk: raw when it is the chunk's own bytes,
/// otherwise a zstd frame the engine's `decode_chunk` accepts.
pub(crate) fn classify(existing: &[u8], digest: &blake3::Hash, chunk: &[u8]) -> Option<Codec> {
    if existing == chunk {
        return Some(Codec::Raw);
    }
    encode::decode(Codec::Zstd, existing, chunk.len(), digest)
        .filter(|decoded| decoded == chunk)
        .map(|_| Codec::Zstd)
}

/// Refuses a folder that is a link, junction or other reparse point.
fn plain_folder(path: &Path) -> io::Result<()> {
    if crate::publish::is_link(&fs::symlink_metadata(path)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is a link; output folders must be plain folders",
                path.display()
            ),
        ));
    }
    Ok(())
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

/// An object that existed when it was written and was gone when read back.
fn vanishing(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{} keeps appearing and disappearing; is something else writing to the output folder?",
        path.display()
    ))
}

/// The bytes of the regular file at `path`, or `None` if nothing is there.
/// A link, junction, folder or other non-regular file is refused rather than
/// followed, and so is a file longer than `limit`, which is read no further.
pub(crate) fn read_plain(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let not_plain = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} isn't a regular file (a link, folder or device); \
                 the publisher never follows one, so check it and remove it by hand",
                path.display()
            ),
        )
    };
    let seen = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if crate::publish::is_link(&seen) || !seen.is_file() {
        return Err(not_plain());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(not_plain());
    }
    // The file opened must be the one checked, not a link swapped in since.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
            return Err(not_plain());
        }
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(corrupt(path, "is longer than any object of its kind"));
    }
    Ok(Some(bytes))
}

/// Creates `path` with `bytes`, failing if it exists. The bytes are written
/// and synced to a temporary file beside it, then linked into place, which
/// fails rather than replace an existing file. So an interrupted run never
/// leaves a partial object under its key.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // A temporary file that already exists is an error, not "the target exists".
    let temp = write_temp(path, bytes).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            io::Error::other(e)
        } else {
            e
        }
    })?;
    let linked = fs::hard_link(&temp, path);
    let _ = fs::remove_file(&temp);
    linked
}

/// Writes and syncs `bytes` to a new temporary file beside `path`.
fn write_temp(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let dir = path.parent().expect("a file in a folder");
    let name = path.file_name().expect("a file name").to_string_lossy();
    // Unique within this run too, so a stale file left by a killed run that
    // had the same process ID can't be mistaken for the target existing.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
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

/// The track a lock holds: what every record in its history must name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub product: String,
    pub channel: String,
    pub os: Os,
    pub arch: Arch,
}

impl Track {
    /// Whether `record` is for this track.
    pub fn names(&self, record: &ReleaseRecord) -> bool {
        record.product().as_str() == self.product
            && record.channel().as_str() == self.channel
            && record.os() == self.os
            && record.arch() == self.arch
    }
}

/// One published release from a track's history, checked: both files are
/// regular files, the record parses, names this track and the position its
/// file name gives, and the signature is one release signature by the key
/// the record names. A record naming a key the publisher was given is verified
/// with it; others are verified by the hub when it downloads them.
#[derive(Debug, Clone)]
pub struct Published {
    pub record: ReleaseRecord,
    pub json: Vec<u8>,
    pub sig: Vec<u8>,
}

/// One track's release records, held by one publisher at a time. The lock is
/// a file created exclusively and removed when this is dropped; a crash can
/// leave it behind, and the error then says which file to delete.
#[derive(Debug)]
pub struct TrackLock {
    dir: PathBuf,
    lock: PathBuf,
    track: Track,
    /// The publisher's key, and those of earlier epochs that it was given.
    keys: Vec<sig::PublicKey>,
}

impl TrackLock {
    /// Locks the track in `dir`, whose history must hold only `track`'s
    /// records. `keys` are the publisher's release key and any of earlier
    /// epochs that it can verify records with.
    pub fn acquire(dir: &Path, track: Track, keys: Vec<sig::PublicKey>) -> io::Result<Self> {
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
            track,
            keys,
        })
    }

    pub fn record_path(&self) -> PathBuf {
        self.dir.join("release.json")
    }

    pub fn signature_path(&self) -> PathBuf {
        self.dir.join("release.sig")
    }

    /// Every published release on this track, by position; see [`read_history`].
    pub fn history(&self) -> io::Result<BTreeMap<Position, Published>> {
        read_history(&self.dir, &self.track, &self.keys)
    }

    /// The highest position published on this track and its record, after
    /// repairing the current pair forward. A replacement an earlier run left
    /// half done leaves one file of the current pair from one published
    /// release and the other from another; the pair is set to whichever of
    /// the two is higher, never lower. A current file that matches nothing
    /// published is an error. The history, not the current pair, says which
    /// positions are taken, so deleting the current pair can't reopen one.
    /// The history is checked in full before anything is repaired from it.
    pub fn published(&self) -> io::Result<Option<(Position, Vec<u8>)>> {
        let record = read_plain(&self.record_path(), MAX_RECORD_LEN)?;
        // Read with the record's limit, so a damaged signature longer than
        // any signature is still replaced when the record matches.
        let signature = read_plain(&self.signature_path(), MAX_RECORD_LEN)?;
        // Checked in full, every pair, before anything is repaired from it.
        let history = self.history()?;
        if record.is_some() || signature.is_some() {
            let newest = history
                .values()
                .rev()
                .find(|p| record.as_ref() == Some(&p.json) || signature.as_ref() == Some(&p.sig))
                .ok_or_else(|| {
                    corrupt(
                        &self.record_path(),
                        "and its signature match no record in history/",
                    )
                })?;
            let intact =
                signature.as_ref() == Some(&newest.sig) && record.as_ref() == Some(&newest.json);
            // Only a pair one of the keys verified is copied into the current pair; a
            // structural check alone never authorises a write.
            if !intact && !knows(&self.keys, newest.record.key_id()) {
                return Err(corrupt(
                    &self.record_path(),
                    "and its signature are half replaced, and the release to repair them from \
                     was signed by another key, which this publisher can't verify; restore the \
                     pair from history/ by hand",
                ));
            }
            if signature.as_ref() != Some(&newest.sig) {
                replace(&self.signature_path(), &newest.sig)?;
            }
            if record.as_ref() != Some(&newest.json) {
                replace(&self.record_path(), &newest.json)?;
            }
        }
        Ok(history
            .into_iter()
            .next_back()
            .map(|(position, p)| (position, p.json)))
    }

    /// Publishes a record and its signature as `<epoch>-<sequence>`: first
    /// into the history (immutable), then the signature, then the record.
    pub fn install(&self, position: Position, record: &[u8], signature: &[u8]) -> io::Result<()> {
        let history = self.dir.join("history");
        let name = format!("{}-{}", position.epoch, position.sequence);
        for (path, bytes) in [
            (history.join(format!("{name}.sig")), signature),
            (history.join(format!("{name}.json")), record),
        ] {
            match read_plain(&path, bytes.len())? {
                Some(existing) if existing == bytes => {}
                Some(_) => return Err(corrupt(&path, "already holds another release")),
                None => write_new(&path, bytes)?,
            }
        }
        replace(&self.signature_path(), signature)?;
        replace(&self.record_path(), record)
    }
}

/// The position in a name such as `1-9.json`, `1-9.sig` or `1-9`.
pub(crate) fn position_of(name: &str) -> Option<Position> {
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    let (epoch, sequence) = stem.split_once('-')?;
    Some(Position {
        epoch: epoch.parse().ok()?,
        sequence: sequence.parse().ok()?,
    })
}

/// The highest sequence of `epoch` that `history/` in the track folder `dir`
/// holds anything of. A publish that stopped between the two files leaves a
/// signature alone, and that position is never signed for again.
pub fn last_sequence(dir: &Path, epoch: u64) -> io::Result<Option<u64>> {
    let entries = match fs::read_dir(dir.join("history")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut last = None;
    for entry in entries {
        let name = entry?.file_name();
        let at = name.to_str().and_then(position_of);
        last = last.max(at.filter(|p| p.epoch == epoch).map(|p| p.sequence));
    }
    Ok(last)
}

/// Every published release in the track folder `dir`, by position, from
/// `history/<epoch>-<sequence>.json` and `.sig`, each checked as
/// [`Published`] says, with the `keys` the caller knows. Every name in
/// `history/` must be exactly as the tool writes it (a temporary file aside),
/// so no record can hide behind another spelling, such as `1-9.JSON`. Across
/// the history, each epoch has one key ID and no key ID serves two epochs
/// (ADR 0005). Anything else is an error, never skipped: the history sets
/// the rollback floor and repairs the current pair.
pub fn read_history(
    dir: &Path,
    track: &Track,
    keys: &[sig::PublicKey],
) -> io::Result<BTreeMap<Position, Published>> {
    let mut out = BTreeMap::new();
    let mut epoch_keys: BTreeMap<u64, (KeyId, PathBuf)> = BTreeMap::new();
    let folder = dir.join("history");
    // A current pair with no history behind it means the history was lost
    // or moved, and the floor it set can't be known.
    let current = ["release.json", "release.sig"]
        .iter()
        .find(|name| fs::symlink_metadata(dir.join(name)).is_ok());
    let lost = |why: &str| corrupt(&dir.join(current.expect("a current file")), why);
    match fs::symlink_metadata(&folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return match current {
                Some(_) => Err(lost("is published but history/ is missing")),
                None => Ok(out),
            };
        }
        Err(e) => return Err(e),
        Ok(_) => plain_folder(&folder)?,
    }
    for entry in fs::read_dir(&folder)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // Only a killed run leaves a temporary file here, and one could hide a
        // record under its name, so it is never skipped silently.
        if name.starts_with('.') && name.ends_with(".tmp") {
            return Err(corrupt(
                &path,
                "is a temporary file an interrupted publish left; if no publish is running, \
                 check that every <epoch>-<sequence>.json it might have held is still in \
                 history/, then delete it",
            ));
        }
        let (stem, is_record) = match (name.strip_suffix(".json"), name.strip_suffix(".sig")) {
            (Some(stem), _) => (stem, true),
            (_, Some(stem)) => (stem, false),
            _ => ("", false),
        };
        let position = stem
            .split_once('-')
            .and_then(|(e, q)| {
                Some(Position {
                    epoch: e.parse().ok()?,
                    sequence: q.parse().ok()?,
                })
            })
            // Exactly as the tool names them, so `01-1` can't shadow `1-1`.
            .filter(|p| format!("{}-{}", p.epoch, p.sequence) == stem)
            .ok_or_else(|| {
                corrupt(
                    &path,
                    "isn't named <epoch>-<sequence>.json or .sig, as the publisher names history files",
                )
            })?;
        // A signature is read with its record; one alone is a publish that
        // stopped between the two, which installing that release again completes.
        if !is_record {
            read_plain(&path, MAX_SIGNATURE_FILE_LEN)?;
            continue;
        }
        let sig_path = path.with_extension("sig");
        let json = read_plain(&path, MAX_RECORD_LEN)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let sig = read_plain(&sig_path, MAX_SIGNATURE_FILE_LEN)?
            .ok_or_else(|| corrupt(&sig_path, "is missing beside its record"))?;
        let record = ReleaseRecord::parse(&json)
            .map_err(|e| corrupt(&path, &format!("isn't a release record ({e})")))?;
        if record.position() != position {
            return Err(corrupt(
                &path,
                "is signed for another position than its name gives",
            ));
        }
        if !track.names(&record) {
            return Err(corrupt(&path, "is a record for another track"));
        }
        check_signature(keys, &record, &json, &sig, &sig_path)?;
        match epoch_keys.get(&position.epoch) {
            Some((id, other)) if *id != record.key_id() => {
                return Err(corrupt(
                    &path,
                    &format!(
                        "names another key than {} for the same epoch; each epoch has one key",
                        other.display()
                    ),
                ));
            }
            Some(_) => {}
            None => {
                if let Some((_, (_, other))) = epoch_keys
                    .iter()
                    .find(|(_, (id, _))| *id == record.key_id())
                {
                    return Err(corrupt(
                        &path,
                        &format!(
                            "names the same key as {} in another epoch; each epoch has its own key",
                            other.display()
                        ),
                    ));
                }
                epoch_keys.insert(position.epoch, (record.key_id(), path.clone()));
            }
        }
        out.insert(position, Published { record, json, sig });
    }
    if out.is_empty() && current.is_some() {
        return Err(lost("is published but history/ holds no record"));
    }
    Ok(out)
}

fn knows(keys: &[sig::PublicKey], id: KeyId) -> bool {
    keys.iter().any(|k| k.key_id() == id)
}

/// Checks that `sig` is one release signature block by the key `record`
/// names, and, when that is one of `keys`, that it verifies.
fn check_signature(
    keys: &[sig::PublicKey],
    record: &ReleaseRecord,
    json: &[u8],
    sig: &[u8],
    path: &Path,
) -> io::Result<()> {
    if let Some(key) = keys.iter().find(|k| k.key_id() == record.key_id()) {
        return sig::verify(key, Purpose::Release, json, sig).map_err(|e| {
            corrupt(
                path,
                &format!("isn't this record's signature by its key ({e})"),
            )
        });
    }
    if signature_key(sig) != Some(record.key_id()) {
        return Err(corrupt(
            path,
            "isn't one release signature by the key its record names",
        ));
    }
    Ok(())
}

/// The key ID of a file holding exactly one pre-hashed Ed25519 (`ED`)
/// signature block whose trusted comment declares a release record, or
/// `None` for anything else. The engine's verifier checks the rest when the
/// hub downloads it.
fn signature_key(file: &[u8]) -> Option<KeyId> {
    if file.len() > MAX_SIGNATURE_FILE_LEN {
        return None;
    }
    let text = std::str::from_utf8(file).ok()?;
    if text.contains('\r') {
        return None;
    }
    let lines: Vec<&str> = text.strip_suffix('\n')?.split('\n').collect();
    let [untrusted, signature, trusted, global] = lines.as_slice() else {
        return None;
    };
    let comment = format!("trusted comment: {}", Purpose::Release.trusted_comment());
    if !untrusted.starts_with("untrusted comment: ") || *trusted != comment {
        return None;
    }
    // The global signature is a bare 64-byte Ed25519 signature.
    let mut global_bin = [0u8; 64];
    if Base64::decode(&mut global_bin, global, None).ok()?.len() != 64 {
        return None;
    }
    let mut bin = [0u8; 74];
    let bin = Base64::decode(&mut bin, signature, None).ok()?;
    if bin.len() != 74 || bin[..2] != *b"ED" {
        return None;
    }
    // Minisign stores the key number little-endian and displays it reversed.
    let hex: String = bin[2..10]
        .iter()
        .rev()
        .map(|b| format!("{b:02X}"))
        .collect();
    KeyId::parse_hex(&hex)
}

impl Drop for TrackLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock);
    }
}

/// The OS or architecture the record's lowercase `name` stands for.
fn from_name<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// The lowercase name the record uses for an OS or architecture.
pub(crate) fn json_name<T: serde::Serialize>(value: &T) -> String {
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

    fn track() -> Track {
        Track {
            product: "hub-test-app".into(),
            channel: "stable".into(),
            os: Os::Windows,
            arch: Arch::X86_64,
        }
    }

    fn throwaway_key() -> crate::key::SigningKey {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        crate::key::SigningKey::from_minisign(&pair.sk).unwrap()
    }

    fn public(key: &crate::key::SigningKey) -> sig::PublicKey {
        sig::PublicKey::parse(&key.public_key()).unwrap()
    }

    /// A signed record for `track()` at epoch 1, `sequence`.
    fn signed(key: &crate::key::SigningKey, sequence: u64) -> Pair {
        let release = crate::publish::Release {
            product: "hub-test-app".into(),
            channel: "stable".into(),
            os: Os::Windows,
            arch: Arch::X86_64,
            build_id: format!("b{sequence}"),
            version: "1.0.0".into(),
            epoch: 1,
            sequence,
            issued_at: 1_797_000_000,
            expires_at: 1_798_000_000,
            min_hub_version: "0.1.0".into(),
        };
        let json = crate::publish::record_json(&release, key, &blake3::hash(b"d"), 1);
        let sig = key.sign(&json, Purpose::Release.trusted_comment());
        (json, sig.into_bytes())
    }

    type Pair = (Vec<u8>, Vec<u8>);

    #[test]
    fn only_one_publisher_holds_a_track() {
        let dir = temp("lock");
        let key = public(&throwaway_key());
        let first = TrackLock::acquire(&dir, track(), vec![key.clone()]).unwrap();
        let err = TrackLock::acquire(&dir, track(), vec![key.clone()]).unwrap_err();
        assert!(err.to_string().contains(".publish.lock"), "{err}");
        drop(first);
        TrackLock::acquire(&dir, track(), vec![key]).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    fn pos(sequence: u64) -> Position {
        Position { epoch: 1, sequence }
    }

    #[test]
    fn a_half_replaced_pair_is_repaired_forward_only() {
        let dir = temp("pair");
        let key = throwaway_key();
        let lock = TrackLock::acquire(&dir, track(), vec![public(&key)]).unwrap();
        let (one, three) = (signed(&key, 1), signed(&key, 3));
        lock.install(pos(1), &one.0, &one.1).unwrap();
        lock.install(pos(3), &three.0, &three.1).unwrap();
        let current = || {
            (
                fs::read(lock.record_path()).unwrap(),
                fs::read(lock.signature_path()).unwrap(),
            )
        };
        assert_eq!(lock.published().unwrap(), Some((pos(3), three.0.clone())));

        // New signature, old record (the usual interruption), and the other
        // way round: either way the pair moves to the newer release.
        for (record, sig) in [(&one.0, &three.1), (&three.0, &one.1)] {
            fs::write(lock.record_path(), record).unwrap();
            fs::write(lock.signature_path(), sig).unwrap();
            assert_eq!(lock.published().unwrap().unwrap().0, pos(3));
            assert_eq!(current(), three);
        }

        // The history keeps the highest position even with no current pair.
        fs::remove_file(lock.record_path()).unwrap();
        fs::remove_file(lock.signature_path()).unwrap();
        assert_eq!(lock.published().unwrap().unwrap().0, pos(3));

        // A pair that matches nothing published is an error, not a guess.
        fs::write(lock.record_path(), b"forged").unwrap();
        fs::write(lock.signature_path(), b"forged").unwrap();
        assert!(lock.published().is_err());
        drop(lock);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_key_id_of_a_release_signature_only() {
        let key = throwaway_key();
        let (json, sig) = signed(&key, 1);
        let id = ReleaseRecord::parse(&json).unwrap().key_id();
        assert_eq!(signature_key(&sig), Some(id));
        let text = String::from_utf8(sig.clone()).unwrap();
        for bad in [
            text.replace("buildmed-hub/release/1", "buildmed-hub/root/1"),
            text.replace('\n', "\r\n"),
            text.trim_end().to_owned(),
            format!("{text}{text}"),
            text.replacen("untrusted comment: ", "comment: ", 1),
            // A global signature that isn't 64 bytes.
            {
                let mut lines: Vec<&str> = text.lines().collect();
                lines[3] = "AAAA";
                format!("{}\n", lines.join("\n"))
            },
        ] {
            assert_eq!(signature_key(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn a_folder_at_an_object_key_is_refused() {
        // A folder at the key is an error, not something to retry or follow.
        let dir = temp("objects");
        let output = Output::create(&dir).unwrap();
        let chunk = vec![b'x'; 1000];
        let digest = blake3::hash(&chunk);
        fs::create_dir(output.chunk_path(&digest)).unwrap();
        let err = output.put_chunk(&digest, &chunk).unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err}");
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
