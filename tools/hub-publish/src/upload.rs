//! Uploading one published track to R2 (#16; ADR 0002, "Retention").
//!
//! The order is what keeps the bucket safe to read at every moment:
//!
//! 1. **Read and check the local track:** the current record and signature,
//!    their history pair, the descriptor they name, every chunk it lists, and
//!    the trust evidence (roots and the key authorisation). The record's
//!    signature is verified with the authorised key.
//! 2. **Take the bucket lock** (`locks/hub-publish.lock`, created with
//!    `If-None-Match: *`), which `prune --apply` takes too.
//! 3. **Plan:** HEAD every object. Refuse a remote record at a higher position
//!    (or the same one with other bytes), or a newer key authorisation.
//! 4. **Budget:** the account's usage plus this plan must stay inside
//!    [`Budget`]. Nothing has been written yet.
//! 5. **Check what R2 already holds:** each existing object is read back.
//!    A chunk must decode, with the codec and encoded length the descriptor
//!    names, to the chunk; any other object must hold the local bytes. Stored
//!    objects are permanent: nothing is ever overwritten.
//! 6. **Create the missing objects** with `If-None-Match: *`: chunks, the
//!    descriptor, the roots, then the history pair. A 412 (another writer, or
//!    an earlier attempt of ours whose answer was lost) is checked as in 5.
//! 7. **Verify** every object written in 6 by reading it back.
//! 8. **Publish last:** the download membership index, key authorisation, then `release.sig`, then
//!    `release.json`, each replaced only if its ETag is still the one seen in
//!    3 (`If-Match`), and read back.
//!
//! A failure anywhere before 8 leaves the bucket's current record as it was,
//! and running the upload again finishes the job.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use hub_engine::descriptor::{BuildDescriptor, Codec};
use hub_engine::digest::Blake3Digest;
use hub_engine::record::{MAX_DESCRIPTOR_LEN, MAX_RECORD_LEN, Position, ReleaseRecord};
use hub_engine::trust::sig::{self, MAX_SIGNATURE_FILE_LEN, Purpose};
use hub_engine::trust::{KeyAuthorisation, MAX_TRUST_DOC_LEN, Root, Signed};

use crate::budget::{Budget, BudgetError, Planned, Usage, UsageSource};
use crate::output::{Track, json_name, read_plain};
use crate::store::{Condition, ObjectInfo, ObjectStore, OpCounts, Put, StoreError};

// Shared across two Cargo workspaces. Keep index.rs dependency-free.
#[path = "../../../worker/src/index.rs"]
mod index;

/// The object both `upload` and `prune --apply` create while they run.
pub const LOCK_KEY: &str = "locks/hub-publish.lock";

/// The most roots read from an evidence folder.
const MAX_ROOTS: u64 = 1024;

/// Why an upload stopped.
#[derive(Debug)]
pub enum UploadError {
    Local {
        path: PathBuf,
        error: io::Error,
    },
    /// The local track or its evidence is incomplete or doesn't check out.
    Invalid(String),
    /// What hubs would refuse by now, or within [`TO_SPARE`].
    Expired {
        what: &'static str,
    },
    /// The bucket holds a release that the output folder doesn't.
    OtherFolder {
        at: Position,
    },
    Store(StoreError),
    Budget(BudgetError),
    /// R2 already holds something else under a key that is never overwritten,
    /// or the current pair changed under us.
    Conflict {
        key: String,
        why: String,
    },
    /// R2's current record is at a higher position than this one.
    Rollback {
        remote: Position,
        local: Position,
    },
    /// Another upload or prune holds the bucket lock.
    Locked {
        bucket: String,
    },
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Invalid(why) => f.write_str(why),
            Self::Expired { what } => write!(
                f,
                "{what} has expired or is about to, so hubs would refuse the build. It wasn't \
                 made the current one; sign it again"
            ),
            Self::OtherFolder { at } => write!(
                f,
                "the bucket holds a release at epoch {} sequence {} that was published from \
                 another folder. Nothing was uploaded; use that folder",
                at.epoch, at.sequence
            ),
            Self::Store(e) => write!(f, "{e}"),
            Self::Budget(e) => write!(f, "{e}"),
            Self::Conflict { key, why } => write!(f, "{key}: {why}"),
            Self::Rollback { remote, local } => write!(
                f,
                "R2's current record is at epoch {} sequence {}, above this one's epoch {} \
                 sequence {}; positions only go up, so nothing was published",
                remote.epoch, remote.sequence, local.epoch, local.sequence
            ),
            Self::Locked { bucket } => write!(
                f,
                "another upload or prune holds the lock of the bucket {bucket} ({LOCK_KEY}); if none \
                 is running, delete that object (npx wrangler r2 object delete {bucket}/{LOCK_KEY} \
                 --remote) and try again"
            ),
        }
    }
}

impl std::error::Error for UploadError {}

impl From<StoreError> for UploadError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

fn local(path: &Path) -> impl FnOnce(io::Error) -> UploadError + '_ {
    move |error| UploadError::Local {
        path: path.to_owned(),
        error,
    }
}

/// What to upload.
#[derive(Debug, Clone)]
pub struct UploadRequest {
    /// `hub-publish`'s output folder.
    pub out: PathBuf,
    pub track: Track,
    /// The public folder `hub-keys` wrote (`roots/`, and `key-auth/` with one
    /// authorisation per channel), or `None` to read `roots/` from the output
    /// folder and `key-auth.json`/`.sig` from the track's.
    pub evidence: Option<PathBuf>,
    /// The record that must be the track's current one, or `None` to upload
    /// whichever is.
    pub record: Option<Vec<u8>>,
    /// Unix seconds, for the budget's staleness check.
    pub now: u64,
}

/// What an upload did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadReport {
    pub position: Position,
    /// Objects the record depends on, the current pair included.
    pub objects: usize,
    /// Objects this run created or replaced.
    pub written: usize,
    pub bytes_written: u64,
    /// Whether R2's current record was already this one.
    pub already_current: bool,
    pub usage: Usage,
    pub ops: OpCounts,
}

/// How an object may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A chunk: what matters is that it decodes to this chunk with this
    /// codec and encoded length.
    Chunk {
        digest: Blake3Digest,
        length: u64,
        codec: Codec,
        encoded_length: u64,
    },
    /// Created once, never overwritten, always these bytes.
    Immutable,
    /// A bounded membership shard, replaced before the current evidence.
    Membership,
    /// Key authorisation and the current pair: replaced in place, last.
    Replaceable,
}

impl Kind {
    fn replaceable(self) -> bool {
        matches!(self, Self::Membership | Self::Replaceable)
    }
}

struct Item {
    key: String,
    kind: Kind,
    /// Where the bytes are on disk.
    path: PathBuf,
    /// The bytes, for small objects read up front; chunks are read when needed.
    bytes: Option<Vec<u8>>,
    size: u64,
}

impl Item {
    fn bytes(&self) -> Result<Vec<u8>, UploadError> {
        if let Some(b) = &self.bytes {
            return Ok(b.clone());
        }
        let b = read_plain(&self.path, self.size as usize)
            .map_err(local(&self.path))?
            .ok_or_else(|| UploadError::Invalid(format!("{} is missing", self.path.display())))?;
        if b.len() as u64 != self.size {
            return Err(UploadError::Invalid(format!(
                "{} isn't the length the descriptor names",
                self.path.display()
            )));
        }
        Ok(b)
    }

    /// Whether `remote` is an acceptable stored copy of this object.
    fn accepts(&self, remote: &[u8]) -> Result<bool, UploadError> {
        Ok(match self.kind {
            Kind::Chunk {
                digest,
                length,
                codec,
                encoded_length,
            } => {
                remote.len() as u64 == encoded_length
                    && hub_engine::download::decode_chunk(codec, remote.to_vec(), length, digest)
                        .is_some()
            }
            _ => remote == self.bytes()?.as_slice(),
        })
    }

    fn limit(&self) -> u64 {
        match self.kind {
            Kind::Chunk { encoded_length, .. } => encoded_length,
            Kind::Immutable => self.size,
            Kind::Membership => index::MAX_BYTES as u64,
            Kind::Replaceable => MAX_RECORD_LEN as u64,
        }
    }
}

/// The track's object key prefix, as the engine's `Track::prefix` writes it.
pub fn track_prefix(track: &Track) -> String {
    format!(
        "releases/{}/{}/{}-{}",
        track.product,
        track.channel,
        json_name(&track.os),
        json_name(&track.arch)
    )
}

fn read_small(path: &Path, limit: usize) -> Result<Vec<u8>, UploadError> {
    read_plain(path, limit)
        .map_err(local(path))?
        .ok_or_else(|| UploadError::Invalid(format!("{} is missing", path.display())))
}

/// The local track, checked: every object the release needs, in upload order.
struct LocalTrack {
    record: ReleaseRecord,
    auth: KeyAuthorisation,
    items: Vec<Item>,
}

/// Keep downloads of a still-valid previous release working across an upload.
/// Only carry forward rows from this exact trusted shard, and drop expired
/// entries on rewrite. Untouched shards enforce the same expiry in the Worker.
fn membership(
    store: &dyn ObjectStore,
    track: &str,
    record: &ReleaseRecord,
    items: &[Item],
    now: u64,
) -> Result<Vec<(Item, Option<ObjectInfo>)>, UploadError> {
    let mut shards = BTreeMap::<String, BTreeMap<[u8; 32], u64>>::new();
    let mut add = |kind, digest: Blake3Digest| {
        let bytes = *digest.as_bytes();
        shards
            .entry(index::key(track, kind, bytes[0]))
            .or_default()
            .insert(bytes, record.expires_at());
    };
    add("descriptors", record.descriptor().blake3());
    for item in items {
        if let Kind::Chunk { digest, .. } = item.kind {
            add("chunks", digest);
        }
    }
    let mut result = Vec::new();
    for (key, mut members) in shards {
        let info = store.head(&key)?;
        if info.is_some() {
            let old =
                store
                    .get(&key, index::MAX_BYTES as u64)?
                    .ok_or_else(|| UploadError::Conflict {
                        key: key.clone(),
                        why: "membership disappeared during upload".into(),
                    })?;
            let rows = index::rows(&key, &old).ok_or_else(|| UploadError::Conflict {
                key: key.clone(),
                why: "invalid download membership index".into(),
            })?;
            for row in rows {
                let expiry = index::expiry(row);
                if expiry > now {
                    let digest = row[..32].try_into().expect("32-byte digest");
                    let end = members.entry(digest).or_default();
                    *end = (*end).max(expiry);
                }
            }
        }
        let mut bytes = format!("{key}\n").into_bytes();
        for (digest, expiry) in members {
            bytes.extend_from_slice(&digest);
            bytes.extend_from_slice(&expiry.to_be_bytes());
        }
        if bytes.len() > index::MAX_BYTES {
            return Err(UploadError::Invalid(format!(
                "{key} exceeds the Worker index limit"
            )));
        }
        result.push((
            Item {
                key,
                kind: Kind::Membership,
                path: PathBuf::new(),
                size: bytes.len() as u64,
                bytes: Some(bytes),
            },
            info,
        ));
    }
    Ok(result)
}

/// What a record describes, as the output folder holds it.
struct Content {
    descriptor_hex: String,
    descriptor_path: PathBuf,
    descriptor_bytes: Vec<u8>,
    /// The chunks, each once.
    items: Vec<Item>,
}

/// Reads and checks the descriptor `record` names. The chunks are only listed.
fn content(out: &Path, record: &ReleaseRecord) -> Result<Content, UploadError> {
    let reference = record.descriptor();
    let descriptor_hex = reference.blake3().to_string();
    let descriptor_path = out.join("descriptors").join(&descriptor_hex);
    let descriptor_bytes = read_small(&descriptor_path, MAX_DESCRIPTOR_LEN)?;
    if descriptor_bytes.len() as u64 != reference.size()
        || blake3::hash(&descriptor_bytes).as_bytes() != reference.blake3().as_bytes()
    {
        return Err(UploadError::Invalid(format!(
            "{} isn't the descriptor the record names",
            descriptor_path.display()
        )));
    }
    let descriptor = BuildDescriptor::parse(&descriptor_bytes)
        .map_err(|e| UploadError::Invalid(format!("{}: {e}", descriptor_path.display())))?;
    let mut chunks: BTreeMap<String, Kind> = BTreeMap::new();
    for file in descriptor.files() {
        for c in file.chunks() {
            let kind = Kind::Chunk {
                digest: c.blake3(),
                length: c.length(),
                codec: c.codec(),
                encoded_length: c.encoded_length(),
            };
            if let Some(seen) = chunks.insert(c.blake3().to_string(), kind)
                && seen != kind
            {
                return Err(UploadError::Invalid(format!(
                    "the descriptor names chunk {} with two encodings",
                    c.blake3()
                )));
            }
        }
    }

    let mut items = Vec::new();
    for (hex, kind) in chunks {
        let Kind::Chunk { encoded_length, .. } = kind else {
            unreachable!()
        };
        items.push(Item {
            key: format!("chunks/{hex}"),
            kind,
            path: out.join("chunks").join(&hex),
            bytes: None,
            size: encoded_length,
        });
    }
    Ok(Content {
        descriptor_hex,
        descriptor_path,
        descriptor_bytes,
        items,
    })
}

/// Checks that `out` holds all of what `record` describes, unchanged.
pub fn check_content(out: &Path, record: &ReleaseRecord) -> Result<(), UploadError> {
    for item in content(out, record)?.items {
        if !item.accepts(&item.bytes()?)? {
            return Err(UploadError::Invalid(format!(
                "{} isn't the chunk it is named for",
                item.path.display()
            )));
        }
    }
    Ok(())
}

fn read_local(req: &UploadRequest) -> Result<LocalTrack, UploadError> {
    let prefix = track_prefix(&req.track);
    let mut dir = req.out.clone();
    dir.extend(prefix.split('/'));
    let record_path = dir.join("release.json");
    let sig_path = dir.join("release.sig");
    let record_bytes = read_plain(&record_path, MAX_RECORD_LEN)
        .map_err(local(&record_path))?
        .ok_or_else(|| {
            UploadError::Invalid(format!(
                "nothing is published on this track in {}; run hub-publish first",
                req.out.display()
            ))
        })?;
    if req.record.as_ref().is_some_and(|r| *r != record_bytes) {
        return Err(UploadError::Invalid(format!(
            "{} isn't the release that was to be uploaded",
            record_path.display()
        )));
    }
    let sig_bytes = read_small(&sig_path, MAX_SIGNATURE_FILE_LEN)?;
    let record = ReleaseRecord::parse(&record_bytes)
        .map_err(|e| UploadError::Invalid(format!("{}: {e}", record_path.display())))?;
    if !req.track.names(&record) {
        return Err(UploadError::Invalid(format!(
            "{} is a record for another track",
            record_path.display()
        )));
    }
    let position = record.position();
    let name = format!("{}-{}", position.epoch, position.sequence);
    let history_json = dir.join("history").join(format!("{name}.json"));
    let history_sig = dir.join("history").join(format!("{name}.sig"));
    if read_small(&history_json, MAX_RECORD_LEN)? != record_bytes
        || read_small(&history_sig, MAX_SIGNATURE_FILE_LEN)? != sig_bytes
    {
        return Err(UploadError::Invalid(format!(
            "{} and its history pair differ; run hub-publish again to repair the track",
            record_path.display()
        )));
    }

    // The evidence: roots 1..n with no gap, and the key authorisation.
    let evidence = req.evidence.clone().unwrap_or_else(|| req.out.clone());
    // hub-keys keeps one authorisation per channel. A track that was published
    // before has its own beside it.
    let (auth_dir, auth_name) = match &req.evidence {
        Some(e) if e.join("key-auth").is_dir() => (e.join("key-auth"), &*req.track.channel),
        Some(e) => (e.clone(), "key-auth"),
        None => (dir.clone(), "key-auth"),
    };
    let auth_file = |end: &str| auth_dir.join(format!("{auth_name}.{end}"));
    let mut roots: Vec<(Root, Vec<u8>, Vec<u8>)> = Vec::new();
    for n in 1..=MAX_ROOTS {
        let json_path = evidence.join("roots").join(format!("{n}.json"));
        let Some(json) = read_plain(&json_path, MAX_TRUST_DOC_LEN).map_err(local(&json_path))?
        else {
            break;
        };
        let sig = read_small(
            &evidence.join("roots").join(format!("{n}.sig")),
            2 * MAX_SIGNATURE_FILE_LEN,
        )?;
        let root = Root::parse(&json)
            .map_err(|e| UploadError::Invalid(format!("{}: {e}", json_path.display())))?;
        if root.version() != n {
            return Err(UploadError::Invalid(format!(
                "{} holds root version {}",
                json_path.display(),
                root.version()
            )));
        }
        roots.push((root, json, sig));
    }
    if roots.is_empty() {
        return Err(UploadError::Invalid(format!(
            "no roots/1.json in {}; pass --evidence with the public folder hub-keys wrote",
            evidence.display()
        )));
    }
    // A root in the bucket is never replaced, so a bad one would stay.
    let chain: Vec<Signed> = roots
        .iter()
        .map(|(_, bytes, signature)| Signed {
            bytes: bytes.clone(),
            signature: signature.clone(),
        })
        .collect();
    crate::roots::verify(&chain).map_err(UploadError::Invalid)?;
    let auth_json = read_small(&auth_file("json"), MAX_TRUST_DOC_LEN)?;
    let auth_sig = read_small(&auth_file("sig"), MAX_SIGNATURE_FILE_LEN)?;
    let auth = KeyAuthorisation::parse(&auth_json)
        .map_err(|e| UploadError::Invalid(format!("key-auth.json: {e}")))?;
    let signer = roots
        .iter()
        .find(|(r, ..)| r.version() == auth.root_version())
        .ok_or_else(|| {
            UploadError::Invalid(format!(
                "key-auth.json names root version {}, which isn't in the evidence",
                auth.root_version()
            ))
        })?;
    sig::verify(signer.0.key(), Purpose::KeyAuth, &auth_json, &auth_sig).map_err(|e| {
        UploadError::Invalid(format!(
            "key-auth.sig doesn't verify with its root's key: {e}"
        ))
    })?;
    if auth.epoch() != position.epoch
        || auth.key().key_id() != record.key_id()
        || !auth
            .products()
            .iter()
            .any(|p| p.as_str() == req.track.product)
        || !auth
            .channels()
            .iter()
            .any(|c| c.as_str() == req.track.channel)
    {
        return Err(UploadError::Invalid(
            "key-auth.json doesn't authorise this record's key, epoch, product and channel".into(),
        ));
    }
    sig::verify(auth.key(), Purpose::Release, &record_bytes, &sig_bytes).map_err(|e| {
        UploadError::Invalid(format!(
            "release.sig doesn't verify with the authorised key: {e}"
        ))
    })?;

    let Content {
        descriptor_hex,
        descriptor_path,
        descriptor_bytes,
        mut items,
    } = content(&req.out, &record)?;
    let mut small = |key: String, kind: Kind, path: PathBuf, bytes: Vec<u8>| {
        items.push(Item {
            key,
            kind,
            path,
            size: bytes.len() as u64,
            bytes: Some(bytes),
        });
    };
    small(
        format!("descriptors/{descriptor_hex}"),
        Kind::Immutable,
        descriptor_path,
        descriptor_bytes,
    );
    for (root, json, sig) in roots {
        let n = root.version();
        let folder = evidence.join("roots");
        // Hubs look for the JSON, and then need the signature.
        small(
            format!("roots/{n}.sig"),
            Kind::Immutable,
            folder.join(format!("{n}.sig")),
            sig,
        );
        small(
            format!("roots/{n}.json"),
            Kind::Immutable,
            folder.join(format!("{n}.json")),
            json,
        );
    }
    small(
        format!("{prefix}/history/{name}.sig"),
        Kind::Immutable,
        history_sig,
        sig_bytes.clone(),
    );
    small(
        format!("{prefix}/history/{name}.json"),
        Kind::Immutable,
        history_json,
        record_bytes.clone(),
    );
    small(
        format!("{prefix}/key-auth.json"),
        Kind::Replaceable,
        auth_file("json"),
        auth_json,
    );
    small(
        format!("{prefix}/key-auth.sig"),
        Kind::Replaceable,
        auth_file("sig"),
        auth_sig,
    );
    small(
        format!("{prefix}/release.sig"),
        Kind::Replaceable,
        sig_path,
        sig_bytes,
    );
    small(
        format!("{prefix}/release.json"),
        Kind::Replaceable,
        record_path,
        record_bytes,
    );
    Ok(LocalTrack {
        record,
        auth,
        items,
    })
}

/// The bucket lock, released (deleted) when dropped.
pub struct BucketLock<'a> {
    store: &'a dyn ObjectStore,
}

impl<'a> BucketLock<'a> {
    pub fn acquire(store: &'a dyn ObjectStore, what: &str, now: u64) -> Result<Self, UploadError> {
        let body = format!("{{\"held_by\":\"hub-publish {what}\",\"since\":{now}}}\n");
        match store.put(LOCK_KEY, body.as_bytes(), &Condition::Absent)? {
            Put::Written => Ok(Self { store }),
            Put::PreconditionFailed => Err(UploadError::Locked {
                bucket: store.bucket().to_owned(),
            }),
        }
    }
}

impl Drop for BucketLock<'_> {
    fn drop(&mut self) {
        let _ = self.store.delete(LOCK_KEY);
    }
}

/// Where the bucket keeps the positions that were taken on a track.
fn positions_prefix(track: &Track) -> String {
    track_prefix(track).replacen("releases/", "locks/positions/", 1)
}

/// The highest sequence of `epoch` that is taken on `track` in `store`: by a
/// reservation, or by anything of a release.
pub fn last_taken(
    store: &dyn ObjectStore,
    track: &Track,
    epoch: u64,
) -> Result<Option<u64>, UploadError> {
    let mut last = None;
    for folder in [
        positions_prefix(track),
        format!("{}/history", track_prefix(track)),
    ] {
        for object in store.list(&format!("{folder}/"))? {
            let name = object.key.rsplit('/').next().unwrap_or_default();
            let at = crate::output::position_of(name).ok_or_else(|| UploadError::Conflict {
                key: object.key.clone(),
                why: "isn't named as a position; check it by hand".into(),
            })?;
            if at.epoch == epoch {
                last = last.max(Some(at.sequence));
            }
        }
    }
    Ok(last)
}

/// Takes `position` on `track`, before anything is signed for it. Only one
/// publisher gets it, from whichever folder or PC, and it is never given back.
pub fn reserve(
    store: &dyn ObjectStore,
    track: &Track,
    position: Position,
    now: u64,
) -> Result<(), UploadError> {
    use std::hash::{BuildHasher, RandomState};
    let key = format!(
        "{}/{}-{}",
        positions_prefix(track),
        position.epoch,
        position.sequence
    );
    // Random, so an answer that was lost can be told from another publisher's.
    let run = RandomState::new().hash_one(now);
    let body = format!("{{\"since\":{now},\"run\":\"{run:016x}\"}}\n");
    if store.put(&key, body.as_bytes(), &Condition::Absent)? == Put::Written
        || store.get(&key, 1024)?.as_deref() == Some(body.as_bytes())
    {
        return Ok(());
    }
    Err(UploadError::Conflict {
        key,
        why: "another publish took this position. Nothing was signed; start again".into(),
    })
}

/// How long a release must still be valid when its current pair is replaced.
/// Far longer than both writes take, so that it can't expire between them.
pub const TO_SPARE: u64 = 3600;

/// Hubs refuse a release once it or its key's permission has ended.
fn valid_at(record: &ReleaseRecord, auth: &KeyAuthorisation, at: u64) -> Result<(), UploadError> {
    for (what, until) in [
        ("the release", record.expires_at()),
        ("its key's permission", auth.expires_at()),
    ] {
        if at >= until {
            return Err(UploadError::Expired { what });
        }
    }
    Ok(())
}

/// Refuses an upload after which the bucket would hold releases from two
/// folders, and neither folder could go on. Called with the bucket lock held.
fn one_folder(
    store: &dyn ObjectStore,
    req: &UploadRequest,
    ours: Position,
) -> Result<(), UploadError> {
    let prefix = track_prefix(&req.track);
    let history = req.out.join(Path::new(&prefix)).join("history");
    for object in store.list(&format!("{prefix}/history/"))? {
        let name = object.key.rsplit('/').next().unwrap_or_default();
        let Some(at) = crate::output::position_of(name) else {
            continue;
        };
        let known = || {
            history
                .join(format!("{}-{}.json", at.epoch, at.sequence))
                .is_file()
        };
        if at > ours || (req.record.is_some() && !known()) {
            return Err(UploadError::OtherFolder { at });
        }
    }
    Ok(())
}

/// [`upload_at`] with a clock that stands still.
pub fn upload(
    store: &dyn ObjectStore,
    usage: &dyn UsageSource,
    budget: &Budget,
    req: &UploadRequest,
) -> Result<UploadReport, UploadError> {
    upload_at(store, usage, budget, req, &|| req.now)
}

/// Uploads the track `req` names from its output folder to `store`. `clock`
/// says whether the release is still valid, also after a long upload.
pub fn upload_at(
    store: &dyn ObjectStore,
    usage: &dyn UsageSource,
    budget: &Budget,
    req: &UploadRequest,
    clock: &dyn Fn() -> u64,
) -> Result<UploadReport, UploadError> {
    let LocalTrack {
        record,
        auth,
        mut items,
    } = read_local(req)?;
    valid_at(&record, &auth, clock().saturating_add(TO_SPARE))?;
    let position = record.position();
    let lock = BucketLock::acquire(store, "upload", req.now)?;

    // 3. Plan.
    let prefix = track_prefix(&req.track);
    let mut remote = Vec::with_capacity(items.len());
    for item in &items {
        let info = store.head(&item.key)?;
        if let Some(info) = &info
            && !item.kind.replaceable()
            && info.size != item.size
        {
            return Err(conflict(item, info.size));
        }
        remote.push(info);
    }
    let shards = membership(
        store,
        prefix.strip_prefix("releases/").expect("track prefix"),
        &record,
        &items,
        req.now,
    )?;
    let shard_count = shards.len() as u64;
    let first_replaceable = items
        .iter()
        .position(|i| i.kind.replaceable())
        .expect("current pair");
    let (indexes, heads): (Vec<_>, Vec<_>) = shards.into_iter().unzip();
    items.splice(first_replaceable..first_replaceable, indexes);
    remote.splice(first_replaceable..first_replaceable, heads);
    let current_key = format!("{prefix}/release.json");
    let mut already_current = false;
    if let Some(bytes) = store.get(&current_key, MAX_RECORD_LEN as u64)? {
        let theirs = ReleaseRecord::parse(&bytes).map_err(|e| UploadError::Conflict {
            key: current_key.clone(),
            why: format!("R2's current record doesn't parse ({e}); check it by hand"),
        })?;
        let local_bytes = items.last().expect("the record").bytes()?;
        if theirs.position() > position {
            return Err(UploadError::Rollback {
                remote: theirs.position(),
                local: position,
            });
        }
        if theirs.position() == position {
            if bytes != local_bytes {
                return Err(UploadError::Conflict {
                    key: current_key,
                    why: "R2 holds another record at this position; positions are never reused"
                        .into(),
                });
            }
            already_current = true;
        }
    }
    one_folder(store, req, position)?;
    let auth_key = format!("{prefix}/key-auth.json");
    if let Some(bytes) = store.get(&auth_key, MAX_TRUST_DOC_LEN as u64)?
        && let Ok(theirs) = KeyAuthorisation::parse(&bytes)
        && theirs.issued_at() > auth.issued_at()
    {
        return Err(UploadError::Conflict {
            key: auth_key,
            why: "R2 holds a newer key authorisation than this one; use the newest evidence".into(),
        });
    }

    // 4. Budget, before anything is written.
    let mut planned = Planned::default();
    let mut writes = 0u64;
    for (item, info) in items.iter().zip(&remote) {
        match info {
            None => {
                planned.new_bytes += item.size;
                writes += 1;
            }
            Some(info) if item.kind.replaceable() => {
                planned.new_bytes += item.size.saturating_sub(info.size);
                writes += 1;
            }
            Some(_) => {}
        }
    }
    // Each write may be retried once, and the lock is one more PUT. The rest is
    // for listing what was published and for hub-release's reservation.
    planned.class_a = 2 * writes + 1 + 16;
    // A read-back for every object, and slack for retries.
    // Also read each old shard to merge it, and compare before replacing it.
    planned.class_b = 2 * items.len() as u64 + 2 * shard_count + 16;
    let usage = budget
        .check(usage, planned, req.now)
        .map_err(UploadError::Budget)?;

    // 5. What R2 already holds must be what the descriptor and history say.
    for (item, info) in items.iter().zip(&remote) {
        if info.is_some() && !item.kind.replaceable() {
            check_stored(store, item)?;
        }
    }

    // 6. Create what's missing, then 7. read it back.
    let mut written = 0usize;
    let mut bytes_written = 0u64;
    for (item, info) in items.iter().zip(&remote) {
        if info.is_some() || item.kind.replaceable() {
            continue;
        }
        let body = item.bytes()?;
        match store.put(&item.key, &body, &Condition::Absent)? {
            Put::Written => {
                written += 1;
                bytes_written += item.size;
            }
            Put::PreconditionFailed => {}
        }
        check_stored(store, item)?;
    }

    // 8. Membership first, then the key authorisation and current pair.
    let mut spare = TO_SPARE;
    for (item, info) in items.iter().zip(&remote) {
        if !item.kind.replaceable() {
            continue;
        }
        // With time to spare before the first of them, and not expired before
        // each of the others.
        if item.kind == Kind::Replaceable {
            valid_at(&record, &auth, clock().saturating_add(spare))?;
            spare = 0;
        }
        let body = item.bytes()?;
        let condition = match info {
            None => Condition::Absent,
            Some(info) => {
                let stored = store.get(&item.key, item.limit())?;
                if stored.as_deref() == Some(body.as_slice()) {
                    continue;
                }
                Condition::Matches(info.etag.clone())
            }
        };
        if store.put(&item.key, &body, &condition)? == Put::Written {
            written += 1;
            bytes_written += item.size;
        }
        if store.get(&item.key, item.limit())?.as_deref() != Some(body.as_slice()) {
            return Err(UploadError::Conflict {
                key: item.key.clone(),
                why: "changed while this upload ran (another publisher?); nothing after it was \
                      published, so check the bucket and run the upload again"
                    .into(),
            });
        }
    }
    drop(lock);
    Ok(UploadReport {
        position,
        objects: items.len(),
        written,
        bytes_written,
        already_current,
        usage,
        ops: store.ops(),
    })
}

fn conflict(item: &Item, size: u64) -> UploadError {
    UploadError::Conflict {
        key: item.key.clone(),
        why: match item.kind {
            Kind::Chunk {
                codec,
                encoded_length,
                ..
            } => format!(
                "R2 holds this chunk as {size} bytes, but the descriptor names it as {} of \
                 {encoded_length} bytes. R2's first encoding is permanent (ADR 0002): delete the \
                 local chunks/ copy and publish again with --upload, which adopts R2's encoding",
                codec_name(codec)
            ),
            _ => format!(
                "R2 holds {size} bytes here, not the local {} bytes; stored objects are never \
                 overwritten, so check it by hand",
                item.size
            ),
        },
    }
}

fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::Raw => "raw",
        Codec::Zstd => "zstd",
    }
}

/// Reads `item` back from `store` and checks it.
fn check_stored(store: &dyn ObjectStore, item: &Item) -> Result<(), UploadError> {
    let stored = store
        .get(&item.key, item.limit())?
        .ok_or_else(|| UploadError::Conflict {
            key: item.key.clone(),
            why: "was written or seen, then read back as missing; is a prune running?".into(),
        })?;
    if !item.accepts(&stored)? {
        return Err(match item.kind {
            Kind::Chunk { .. } => conflict(item, stored.len() as u64),
            _ => UploadError::Conflict {
                key: item.key.clone(),
                why: "R2 holds other bytes here; stored objects are never overwritten, so check \
                      it by hand"
                    .into(),
            },
        });
    }
    Ok(())
}

/// Adopts R2's stored encoding for a chunk before the publisher stores its
/// own (`--upload`): if R2 holds `chunks/<digest>`, it must decode to `chunk`,
/// and it becomes the local object, so the descriptor names R2's codec and
/// encoded length (ADR 0002). A local object with another encoding is an
/// error: delete it and publish again.
pub fn adopt_remote_chunk(
    store: &dyn ObjectStore,
    chunks_dir: &Path,
    digest: &blake3::Hash,
    chunk: &[u8],
) -> Result<(), String> {
    let hex = digest.to_hex();
    let key = format!("chunks/{hex}");
    let limit = chunk.len() + chunk.len() / 8 + 4096;
    let Some(remote) = store.get(&key, limit as u64).map_err(|e| e.to_string())? else {
        return Ok(());
    };
    let codec = crate::output::classify(&remote, digest, chunk).ok_or_else(|| {
        format!("R2's {key} doesn't decode to the chunk it is named for; check it by hand")
    })?;
    let path = chunks_dir.join(hex.as_str());
    match read_plain(&path, limit).map_err(|e| format!("{}: {e}", path.display()))? {
        Some(mine) => {
            let ours = crate::output::classify(&mine, digest, chunk);
            if ours != Some(codec) || mine.len() != remote.len() {
                return Err(format!(
                    "R2 holds {key} as {} of {} bytes, and {} holds another encoding. R2's first \
                     encoding is permanent (ADR 0002): delete the local file and publish again",
                    codec_name(codec),
                    remote.len(),
                    path.display()
                ));
            }
            Ok(())
        }
        None => match crate::output::write_new(&path, &remote) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        },
    }
}
