//! Publishing one build: chunk every file, store the chunks and the build
//! descriptor, then sign and store the release record (ADR 0002).
//!
//! Every document is checked with the engine's own parser before it is
//! written, and the record's signature with the engine's verifier, so the
//! publisher can't write something the hub would refuse. Paths are checked
//! before any chunk is stored.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use hub_engine::descriptor::{BuildDescriptor, Codec};
use hub_engine::digest::Blake3Digest;
use hub_engine::error::DocumentError;
use hub_engine::record::{Arch, KeyId, Os, Position, ReleaseRecord};
use hub_engine::trust::sig::{self, Purpose};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::chunking;
use crate::key::SigningKey;
use crate::output::{Output, Published, Track, TrackLock, read_history};
use crate::private::HomeFolder;

/// The descriptor and record schema versions this publisher writes.
const SCHEMA: u64 = 1;

/// What the release record says about the build, apart from the key and the
/// descriptor, which the publisher fills in.
#[derive(Debug, Clone)]
pub struct Release {
    pub product: String,
    pub channel: String,
    pub os: Os,
    pub arch: Arch,
    pub build_id: String,
    pub version: String,
    pub epoch: u64,
    pub sequence: u64,
    /// Unix seconds. Given, never read from the clock here, so the output is reproducible.
    pub issued_at: u64,
    pub expires_at: u64,
    pub min_hub_version: String,
}

/// How a build's containers are protected (ADR 0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerMode {
    FullHash,
    IostoreRuntimeVerified,
}

/// How to start the product. The executable is marked executable; no other
/// file is, so the output doesn't depend on the publishing OS's file modes.
#[derive(Debug, Clone)]
pub struct Launch {
    pub executable: String,
    pub arguments: Vec<String>,
    pub working_directory: Option<String>,
    pub container_mode: ContainerMode,
}

/// What a publish wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub files: usize,
    pub total_bytes: u64,
    /// Chunk references in the descriptor, counting repeats.
    pub chunks: usize,
    /// Chunk objects this run wrote; the rest were already stored.
    pub chunks_written: usize,
    pub stored_bytes_written: u64,
    pub descriptor: blake3::Hash,
    pub descriptor_len: usize,
    pub record: PathBuf,
    pub signature: PathBuf,
}

/// Why a publish stopped.
#[derive(Debug)]
pub enum PublishError {
    Io {
        path: PathBuf,
        error: io::Error,
    },
    /// A file or folder the publisher won't copy: a link or reparse point, a
    /// device, or a name that isn't UTF-8.
    Unsupported {
        path: PathBuf,
        why: &'static str,
    },
    /// The engine would refuse this document.
    Document {
        what: &'static str,
        error: DocumentError,
    },
    /// The release key's own signature didn't verify.
    Signature(sig::SigError),
    /// The key, the build and the output overlap, or the output is inside a
    /// Git working tree, where product objects could be committed.
    Overlap(&'static str),
    /// A record is already published for this track at this position or a
    /// higher one, with other bytes. Positions only go up (ADR 0002).
    Position {
        stored: Position,
        new: Position,
    },
    /// The release key doesn't fit the track's history: each epoch has one
    /// key, and no key serves two epochs (ADR 0005).
    Key {
        stored: Position,
        why: &'static str,
    },
    /// The build ID is already published with another descriptor. Build IDs
    /// are immutable (ADR 0002).
    BuildId {
        build_id: String,
        channel: String,
        stored: Position,
    },
    /// A build file names somebody's home folder, as a compiler leaves it in
    /// a program. Where it is, and not whose: this may be shown in public.
    HomeFolder {
        file: String,
        at: usize,
    },
    /// A file isn't what the build's list says, or isn't on it.
    NotAsListed(String),
    /// The track's history has no such record.
    UnknownRecord,
    /// What the record to publish again describes isn't all in the output
    /// folder, unchanged.
    Content(String),
    /// R2 couldn't be read, or holds a chunk the publisher can't adopt (#16).
    Remote(String),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Unsupported { path, why } => write!(f, "{}: {why}", path.display()),
            Self::Document { what, error } => {
                write!(f, "the hub would refuse this {what}: {error}")
            }
            Self::Signature(error) => write!(f, "the record's signature doesn't verify: {error}"),
            Self::Overlap(why) => f.write_str(why),
            Self::Position { stored, new } => write!(
                f,
                "a release at epoch {} sequence {} is already published; this one is at epoch {} sequence {}, \
                 and a new release needs a higher position",
                stored.epoch, stored.sequence, new.epoch, new.sequence
            ),
            Self::Key { stored, why } => write!(
                f,
                "{why} (the release at epoch {} sequence {}); each epoch has its own release key",
                stored.epoch, stored.sequence
            ),
            Self::BuildId {
                build_id,
                channel,
                stored,
            } => write!(
                f,
                "build ID {build_id} is already published on channel {channel}, at epoch {} \
                 sequence {}, with another descriptor; build IDs are immutable, so give this \
                 build a new one",
                stored.epoch, stored.sequence
            ),
            Self::HomeFolder { file, at } => write!(
                f,
                "{file} holds the path of somebody's home folder, at byte {at:#x}. Build it again \
                 with rustc's --remap-path-prefix for the home folder, Cargo's folder and the \
                 checkout, as scripts/build_installer.py does"
            ),
            Self::NotAsListed(file) => write!(
                f,
                "{file} isn't the file that was packaged: the build changed while it was being \
                 published. Nothing was signed"
            ),
            Self::UnknownRecord => {
                f.write_str("the track's history has no such record that can be verified")
            }
            Self::Content(why) => write!(
                f,
                "the build can't be published again from this folder: {why}. Nothing was signed"
            ),
            Self::Remote(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for PublishError {}

fn io_at(path: &Path) -> impl FnOnce(io::Error) -> PublishError + '_ {
    move |error| PublishError::Io {
        path: path.to_owned(),
        error,
    }
}

/// Publishes the build in `build` into `out`.
pub fn publish(
    build: &Path,
    out: &Path,
    release: &Release,
    launch: &Launch,
    key: &SigningKey,
) -> Result<Summary, PublishError> {
    publish_with(build, out, release, launch, key, With::default())
}

/// The files a build must consist of, by path: the SHA-256 in lowercase hex,
/// and the size.
pub type Listed = BTreeMap<String, (String, u64)>;

/// What [`publish_with`] can use besides the build.
#[derive(Clone, Copy, Default)]
pub struct With<'a> {
    /// R2, for `--upload`: each chunk the output folder doesn't hold is first
    /// looked up there. One R2 already holds is adopted with its stored
    /// encoding, so the descriptor names R2's codec and encoded length (ADR
    /// 0002, #16). Only read; [`crate::upload`] writes.
    pub remote: Option<&'a dyn crate::store::ObjectStore>,
    /// The very bytes that are stored must be these files, all of them and no
    /// others. Checking the folder before can't promise that: it may change in
    /// between.
    pub listed: Option<&'a Listed>,
    /// The keys of earlier epochs, to verify their records.
    pub earlier: &'a [sig::PublicKey],
}

/// [`publish`], with what it can use besides.
pub fn publish_with(
    build: &Path,
    out: &Path,
    release: &Release,
    launch: &Launch,
    key: &SigningKey,
    with: With<'_>,
) -> Result<Summary, PublishError> {
    let With {
        remote,
        listed,
        earlier,
    } = with;
    check_locations(build, out, key)?;
    let files = list_files(build)?;
    refuse_key_copies(&files, key)?;
    if let Some(listed) = listed {
        let found: BTreeSet<&String> = files.iter().map(|f| &f.name).collect();
        let wanted: BTreeSet<&String> = listed.keys().collect();
        if let Some(file) = found.symmetric_difference(&wanted).next() {
            return Err(PublishError::NotAsListed((*file).clone()));
        }
    }
    // Check every path, the launch entry and the record's fields before
    // storing anything, using placeholders: every file empty, with the digest
    // of no bytes, except the launch file, which gets one byte in one chunk,
    // since the engine refuses an empty launch file (#50). Keeping the others
    // empty keeps the placeholder no larger than the real descriptor.
    let empty = blake3::hash(b"").to_hex().to_string();
    let zeros = "0".repeat(64);
    let placeholder = descriptor_json(
        launch,
        files.iter().map(|f| {
            let is_entry = f.name == launch.executable;
            FileJson {
                path: f.name.clone(),
                length: u64::from(is_entry),
                blake3: if is_entry {
                    zeros.clone()
                } else {
                    empty.clone()
                },
                executable: is_entry,
                chunks: if is_entry {
                    vec![ChunkJson {
                        blake3: zeros.clone(),
                        length: 1,
                        codec: Codec::Raw,
                        encoded_length: 1,
                    }]
                } else {
                    Vec::new()
                },
            }
        }),
    );
    check_descriptor(&placeholder)?;
    let new = check_record(&record_json(release, key, &blake3::hash(b""), 1))?.position();
    let public = sig::PublicKey::parse(&key.public_key()).map_err(PublishError::Signature)?;

    // One publisher per track from here on, and the position and key checked
    // against the track's history before any object is stored.
    let output = Output::create(out).map_err(io_at(out))?;
    let dir = output
        .track_dir(&release.product, &release.channel, release.os, release.arch)
        .map_err(io_at(out))?;
    let this_track = Track {
        product: release.product.clone(),
        channel: release.channel.clone(),
        os: release.os,
        arch: release.arch,
    };
    let keys = [std::slice::from_ref(&public), earlier].concat();
    let track = TrackLock::acquire(&dir, this_track, keys.clone()).map_err(io_at(&dir))?;

    // Every track's history, checked, before anything is repaired or stored:
    // epochs and their keys are shared by every track (ADR 0005), and a build
    // ID names one build on every channel of its product and platform, since
    // the hub keeps one active build per product (ADR 0002).
    let all = histories(&output, &keys)?;
    check_keys(&all, new, public.key_id())?;

    // The highest position in the track's history; the same position again
    // is allowed only for the same record, checked once it is built.
    let stored = track.published().map_err(io_at(&dir))?.map(|(p, _)| p);
    let history = track.history().map_err(io_at(&dir))?;
    if let Some(stored) = stored
        && new < stored
    {
        return Err(PublishError::Position { stored, new });
    }

    let mut summary = Summary {
        files: files.len(),
        total_bytes: 0,
        chunks: 0,
        chunks_written: 0,
        stored_bytes_written: 0,
        descriptor: blake3::hash(b""),
        descriptor_len: 0,
        record: track.record_path(),
        signature: track.signature_path(),
    };
    let mut entries = Vec::with_capacity(files.len());
    for file in &files {
        let source = File::open(&file.path).map_err(io_at(&file.path))?;
        let mut whole = blake3::Hasher::new();
        let mut sha256 = Sha256::new();
        let mut home = HomeFolder::default();
        let mut length = 0u64;
        let mut chunks = Vec::new();
        for chunk in chunking::chunks(BufReader::new(source)) {
            let chunk = chunk.map_err(io_at(&file.path))?;
            whole.update(&chunk);
            sha256.update(&chunk);
            home.read(&chunk);
            length += chunk.len() as u64;
            let digest = blake3::hash(&chunk);
            if let Some(store) = remote {
                crate::upload::adopt_remote_chunk(
                    store,
                    &output.root().join("chunks"),
                    &digest,
                    &chunk,
                )
                .map_err(PublishError::Remote)?;
            }
            let stored = output
                .put_chunk(&digest, &chunk)
                .map_err(io_at(&output.chunk_path(&digest)))?;
            if stored.written {
                summary.chunks_written += 1;
                summary.stored_bytes_written += stored.encoded_length;
            }
            chunks.push(ChunkJson {
                blake3: digest.to_hex().to_string(),
                length: chunk.len() as u64,
                codec: stored.codec,
                encoded_length: stored.encoded_length,
            });
        }
        // What was read is what is published, so this is where it is checked.
        if let Some(at) = home.end() {
            return Err(PublishError::HomeFolder {
                file: file.name.clone(),
                at,
            });
        }
        if let Some((wanted, size)) = listed.and_then(|l| l.get(&file.name)) {
            let digest = sha256.finalize();
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            if (&hex, &length) != (wanted, size) {
                return Err(PublishError::NotAsListed(file.name.clone()));
            }
        }
        summary.total_bytes += length;
        summary.chunks += chunks.len();
        entries.push(FileJson {
            path: file.name.clone(),
            length,
            blake3: whole.finalize().to_hex().to_string(),
            executable: file.name == launch.executable,
            chunks,
        });
    }

    let descriptor = descriptor_json(launch, entries);
    check_descriptor(&descriptor)?;
    let digest = output
        .put_descriptor(&descriptor)
        .map_err(io_at(&output.root().join("descriptors")))?;
    summary.descriptor = digest;
    summary.descriptor_len = descriptor.len();

    let (all, history) = (&all, &history);
    sign_and_install(
        release,
        key,
        &digest,
        descriptor.len() as u64,
        all,
        history,
        &track,
    )?;
    Ok(summary)
}

/// Publishes what `record` describes again, at a higher position: to put an
/// earlier build back, or to sign one with another key. `record` is one of the
/// track's own, byte for byte. If neither `key` nor one of the `earlier` ones
/// signed it, it can't be verified, and it isn't published. Its version and the hub it
/// needs stay as they were; `times` are when the new record is issued and when
/// it expires. Everything it describes must still be in `out`.
pub fn republish(
    out: &Path,
    this: &Track,
    record: &[u8],
    position: Position,
    times: (u64, u64),
    key: &SigningKey,
    earlier: &[sig::PublicKey],
) -> Result<ReleaseRecord, PublishError> {
    let public = sig::PublicKey::parse(&key.public_key()).map_err(PublishError::Signature)?;
    let output = Output::create(out).map_err(io_at(out))?;
    let dir = output
        .track_dir(&this.product, &this.channel, this.os, this.arch)
        .map_err(io_at(out))?;
    let keys = [std::slice::from_ref(&public), earlier].concat();
    let track = TrackLock::acquire(&dir, this.clone(), keys.clone()).map_err(io_at(&dir))?;
    let all = histories(&output, &keys)?;
    check_keys(&all, position, public.key_id())?;
    let stored = track.published().map_err(io_at(&dir))?.map(|(p, _)| p);
    if let Some(stored) = stored
        && position <= stored
    {
        return Err(PublishError::Position {
            stored,
            new: position,
        });
    }
    let history = track.history().map_err(io_at(&dir))?;
    let old = history
        .values()
        .find(|p| p.json == record && keys.iter().any(|k| k.key_id() == p.record.key_id()))
        .ok_or(PublishError::UnknownRecord)?;
    crate::upload::check_content(out, &old.record)
        .map_err(|e| PublishError::Content(e.to_string()))?;
    let release = Release {
        product: this.product.clone(),
        channel: this.channel.clone(),
        os: this.os,
        arch: this.arch,
        build_id: old.record.build_id().as_str().to_owned(),
        version: old.record.version().to_owned(),
        epoch: position.epoch,
        sequence: position.sequence,
        issued_at: times.0,
        expires_at: times.1,
        min_hub_version: old.record.min_hub_version().to_string(),
    };
    let named = old.record.descriptor();
    let digest = blake3::Hash::from_bytes(*named.blake3().as_bytes());
    sign_and_install(&release, key, &digest, named.size(), &all, &history, &track)
}

/// Makes `record`, the newest in the track's history, its current one. A
/// publish that stopped after writing the history leaves the one before in its
/// place.
pub fn make_current(
    out: &Path,
    this: &Track,
    record: &[u8],
    keys: &[sig::PublicKey],
) -> Result<(), PublishError> {
    let output = Output::create(out).map_err(io_at(out))?;
    let dir = output
        .track_dir(&this.product, &this.channel, this.os, this.arch)
        .map_err(io_at(out))?;
    let track = TrackLock::acquire(&dir, this.clone(), keys.to_vec()).map_err(io_at(&dir))?;
    let history = track.history().map_err(io_at(&dir))?;
    // Reading the history verified the ones these keys signed.
    let (at, found) = history
        .iter()
        .next_back()
        .filter(|(_, p)| p.json == record)
        .filter(|(_, p)| keys.iter().any(|k| k.key_id() == p.record.key_id()))
        .ok_or(PublishError::UnknownRecord)?;
    track
        .install(*at, &found.json, &found.sig)
        .map_err(io_at(&dir))
}

/// Every track's history in `output`, checked.
fn histories(output: &Output, keys: &[sig::PublicKey]) -> Result<Vec<TrackHistory>, PublishError> {
    let releases = output.root().join("releases");
    let mut all = Vec::new();
    for (dir, track) in output.tracks().map_err(io_at(&releases))? {
        let history = read_history(&dir, &track, keys).map_err(io_at(&dir))?;
        all.push((track, history));
    }
    Ok(all)
}

type TrackHistory = (Track, BTreeMap<Position, Published>);

/// Signs `release`'s record of the descriptor, and makes it the track's
/// current one. `history` is the track's own; `all` holds every track's.
fn sign_and_install(
    release: &Release,
    key: &SigningKey,
    digest: &blake3::Hash,
    descriptor_len: u64,
    all: &[TrackHistory],
    history: &BTreeMap<Position, Published>,
    track: &TrackLock,
) -> Result<ReleaseRecord, PublishError> {
    let public = sig::PublicKey::parse(&key.public_key()).map_err(PublishError::Signature)?;
    let record = record_json(release, key, digest, descriptor_len);
    let checked = check_record(&record)?;
    let new = checked.position();
    let signature = key.sign(&record, Purpose::Release.trusted_comment());
    sig::verify(&public, Purpose::Release, &record, signature.as_bytes())
        .map_err(PublishError::Signature)?;

    // A build ID names one descriptor for good, and a position already
    // published takes only the same record again.
    let named = (Blake3Digest::from(*digest.as_bytes()), descriptor_len);
    for (t, history) in all {
        if t.product != release.product || t.os != release.os || t.arch != release.arch {
            continue;
        }
        for (&at, published) in history {
            let theirs = published.record.descriptor();
            if published.record.build_id().as_str() == release.build_id
                && (theirs.blake3(), theirs.size()) != named
            {
                return Err(PublishError::BuildId {
                    build_id: release.build_id.clone(),
                    channel: t.channel.clone(),
                    stored: at,
                });
            }
        }
    }
    if let Some(existing) = history.get(&new)
        && existing.json != record
    {
        let stored = history.keys().next_back().copied().unwrap_or(new);
        return Err(PublishError::Position { stored, new });
    }
    let path = track.record_path();
    track
        .install(new, &record, signature.as_bytes())
        .map_err(io_at(path.parent().unwrap_or(&path)))?;
    Ok(checked)
}

/// Checks that each epoch has one key ID across every track's history, that
/// no key ID serves two epochs, and that `key` fits: it is the key of epoch
/// `new.epoch` if that has one, and no other epoch's (ADR 0005).
fn check_keys(all: &[TrackHistory], new: Position, key: KeyId) -> Result<(), PublishError> {
    let mut epochs: BTreeMap<u64, (KeyId, Position)> = BTreeMap::new();
    for (&at, published) in all.iter().flat_map(|(_, history)| history) {
        let id = published.record.key_id();
        match epochs.get(&at.epoch) {
            Some((known, _)) if *known != id => {
                return Err(PublishError::Key {
                    stored: at,
                    why: "the output's tracks name two keys for one epoch",
                });
            }
            Some(_) => {}
            None => {
                if epochs.values().any(|(known, _)| *known == id) {
                    return Err(PublishError::Key {
                        stored: at,
                        why: "the output's tracks use one key for two epochs",
                    });
                }
                epochs.insert(at.epoch, (id, at));
            }
        }
    }
    if let Some((known, at)) = epochs.get(&new.epoch)
        && *known != key
    {
        return Err(PublishError::Key {
            stored: *at,
            why: "this epoch was published with another release key",
        });
    }
    if let Some((_, (_, at))) = epochs
        .iter()
        .find(|(epoch, (known, _))| **epoch != new.epoch && *known == key)
    {
        return Err(PublishError::Key {
            stored: *at,
            why: "this release key was used for another epoch",
        });
    }
    Ok(())
}

/// Refuses a key file inside the build (it would be published), an output
/// folder inside the build or holding it (a re-run would publish the
/// output), and an output folder inside a Git working tree (the repo is
/// public, and product builds stay private).
fn check_locations(build: &Path, out: &Path, key: &SigningKey) -> Result<(), PublishError> {
    let build = resolve(build).map_err(io_at(build))?;
    let out = resolve(out).map_err(io_at(out))?;
    if let Some(source) = key.source()
        && (source.starts_with(&build) || source.starts_with(&out))
    {
        return Err(PublishError::Overlap(
            "the release key file is inside the build or output folder; keep it outside, or it would be published",
        ));
    }
    if out.starts_with(&build) || build.starts_with(&out) {
        return Err(PublishError::Overlap(
            "the output folder and the build folder overlap; use separate folders",
        ));
    }
    if crate::key::in_git_tree(&out).map_err(io_at(&out))? {
        return Err(PublishError::Overlap(
            "the output folder is inside a Git working tree; product objects stay out of the repo",
        ));
    }
    Ok(())
}

/// Refuses a build file with the key file's exact bytes: a hard link to it,
/// or a copy, that the path checks can't see.
fn refuse_key_copies(files: &[SourceFile], key: &SigningKey) -> Result<(), PublishError> {
    let Some((len, digest)) = key.source_fingerprint() else {
        return Ok(());
    };
    for file in files {
        let meta = fs::metadata(&file.path).map_err(io_at(&file.path))?;
        if meta.len() == len {
            let bytes = fs::read(&file.path).map_err(io_at(&file.path))?;
            if blake3::hash(&bytes) == digest {
                return Err(PublishError::Overlap(
                    "a build file is a copy of or link to the release key file; remove it from the build",
                ));
            }
        }
    }
    Ok(())
}

/// `path` made absolute with every link resolved, for the parts that exist.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut missing = Vec::new();
    let mut existing = path.to_owned();
    loop {
        match fs::canonicalize(&existing) {
            Ok(mut full) => {
                full.extend(missing.iter().rev());
                return Ok(full);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let name = existing.file_name().map(ToOwned::to_owned).ok_or(e)?;
                missing.push(name);
                existing = match existing.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
                    _ => std::env::current_dir()?,
                };
            }
            Err(e) => return Err(e),
        }
    }
}

fn check_descriptor(bytes: &[u8]) -> Result<BuildDescriptor, PublishError> {
    BuildDescriptor::parse(bytes).map_err(|error| PublishError::Document {
        what: "build descriptor",
        error,
    })
}

fn check_record(bytes: &[u8]) -> Result<ReleaseRecord, PublishError> {
    ReleaseRecord::parse(bytes).map_err(|error| PublishError::Document {
        what: "release record",
        error,
    })
}

/// One file to publish: its descriptor path and where it is on disk.
struct SourceFile {
    name: String,
    path: PathBuf,
}

/// Every regular file under `root`, sorted by descriptor path (byte order), so
/// the descriptor doesn't depend on the order the OS lists folders in. Links,
/// junctions and other reparse points are refused rather than followed.
fn list_files(root: &Path) -> Result<Vec<SourceFile>, PublishError> {
    let meta = fs::symlink_metadata(root).map_err(io_at(root))?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(PublishError::Unsupported {
            path: root.to_owned(),
            why: "the build must be a plain folder",
        });
    }
    let mut out = Vec::new();
    let mut stack = vec![(root.to_owned(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(io_at(&dir))? {
            let entry = entry.map_err(io_at(&dir))?;
            let path = entry.path();
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| PublishError::Unsupported {
                    path: path.clone(),
                    why: "the name isn't valid Unicode",
                })?;
            let meta = fs::symlink_metadata(&path).map_err(io_at(&path))?;
            let name = format!("{prefix}{name}");
            if is_link(&meta) {
                return Err(PublishError::Unsupported {
                    path,
                    why: "links, junctions and other reparse points aren't published",
                });
            } else if meta.is_dir() {
                stack.push((path, format!("{name}/")));
            } else if meta.is_file() {
                out.push(SourceFile { name, path });
            } else {
                return Err(PublishError::Unsupported {
                    path,
                    why: "only regular files are published",
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

// ---- The documents, in the field order of the engine's vectors ----

#[derive(Serialize)]
struct DescriptorJson<'a> {
    schema: u64,
    container_mode: ContainerMode,
    entry: EntryJson<'a>,
    files: Vec<FileJson>,
}

#[derive(Serialize)]
struct EntryJson<'a> {
    executable: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    arguments: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    working_directory: Option<&'a str>,
}

#[derive(Serialize)]
struct FileJson {
    path: String,
    length: u64,
    blake3: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    executable: bool,
    chunks: Vec<ChunkJson>,
}

#[derive(Serialize)]
struct ChunkJson {
    blake3: String,
    length: u64,
    #[serde(serialize_with = "codec_name")]
    codec: Codec,
    encoded_length: u64,
}

fn codec_name<S: serde::Serializer>(codec: &Codec, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(match codec {
        Codec::Raw => "raw",
        Codec::Zstd => "zstd",
    })
}

fn descriptor_json(launch: &Launch, files: impl IntoIterator<Item = FileJson>) -> Vec<u8> {
    let doc = DescriptorJson {
        schema: SCHEMA,
        container_mode: launch.container_mode,
        entry: EntryJson {
            executable: &launch.executable,
            arguments: &launch.arguments,
            working_directory: launch.working_directory.as_deref(),
        },
        files: files.into_iter().collect(),
    };
    let mut bytes = serde_json::to_vec_pretty(&doc).expect("serialises");
    bytes.push(b'\n');
    bytes
}

#[derive(Serialize)]
struct RecordJson<'a> {
    schema: u64,
    product: &'a str,
    channel: &'a str,
    os: Os,
    arch: Arch,
    build_id: &'a str,
    version: &'a str,
    key_id: String,
    epoch: u64,
    sequence: u64,
    issued_at: u64,
    expires_at: u64,
    min_hub_version: &'a str,
    descriptor: DescriptorRefJson,
}

#[derive(Serialize)]
struct DescriptorRefJson {
    blake3: String,
    size: u64,
}

pub(crate) fn record_json(
    release: &Release,
    key: &SigningKey,
    descriptor: &blake3::Hash,
    size: u64,
) -> Vec<u8> {
    let doc = RecordJson {
        schema: SCHEMA,
        product: &release.product,
        channel: &release.channel,
        os: release.os,
        arch: release.arch,
        build_id: &release.build_id,
        version: &release.version,
        key_id: key.key_id(),
        epoch: release.epoch,
        sequence: release.sequence,
        issued_at: release.issued_at,
        expires_at: release.expires_at,
        min_hub_version: &release.min_hub_version,
        descriptor: DescriptorRefJson {
            blake3: descriptor.to_hex().to_string(),
            size,
        },
    };
    let mut bytes = serde_json::to_vec_pretty(&doc).expect("serialises");
    bytes.push(b'\n');
    bytes
}
