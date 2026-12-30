//! The trust chain (ADR 0003; ADR 0004, "Who advances trust state" and "Before
//! every launch"; ADR 0005).
//!
//! [`Trust`] is the whole interface. It answers two questions from signed
//! evidence and local trust state:
//! - [`Trust::accept`]: may this release be installed or updated to? Expiry,
//!   retired epochs and the anti-rollback floor all count.
//! - [`Trust::authorise_launch`]: may this installed build launch, offline?
//!   Only a revoked epoch, a bad signature or a changed descriptor stop it.
//!
//! Both read the machine anchor and the user's checkpoint through a
//! [`TrustStore`], and raise the checkpoint with whatever newer state they
//! verify. Neither ever lowers it.

pub(crate) mod documents;
pub mod files;
pub mod sig;
pub(crate) mod state;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::WindowsTrustStore;

use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::descriptor::BuildDescriptor;
use crate::digest::Blake3Digest;
use crate::error::DocumentError;
use crate::record::{HubVersion, Position, ReleaseRecord};
// The publisher and key ceremony also validate these signed documents.
pub use documents::{EpochStatus, KeyAuthorisation, MAX_TRUST_DOC_LEN, Root};
use sig::{Purpose, SigError};
use state::{Anchor, Checkpoint, Floors, StoredRoot};

pub use state::{Embedded, MAX_ROOTS, MAX_STATE_LEN, Track};

/// Where trust state is kept between runs. This is the file-access seam: the
/// Windows implementation resolves the paths in ADR 0004 and applies its safe
/// path handling and ACL checks; tests use memory.
pub trait TrustStore {
    /// The machine anchor's bytes, or `None` if there is none.
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>>;
    /// Hold the same exclusive lock from the first read through every save,
    /// including a root learnt from evidence whose release is later refused.
    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>>;
}

/// Only a live guard can read or replace the checkpoint. Drop releases the lock.
pub trait LockedCheckpoint {
    /// This user's checkpoint's bytes, or `None` if there is none yet.
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>>;
    /// Replaces this user's checkpoint as a whole, atomically.
    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()>;
}

fn read_bounded(file: std::fs::File) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(MAX_STATE_LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_STATE_LEN {
        return Err(io::Error::other("trust state exceeds 4 MiB"));
    }
    Ok(bytes)
}

const LOCK_WAIT: Duration = Duration::from_secs(10);

fn lock_checkpoint_file(file: &std::fs::File, timeout: Duration) -> io::Result<()> {
    use std::fs::TryLockError;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if start.elapsed() >= timeout => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another BuildMed Hub is busy updating the trust checkpoint. Try again.",
                ));
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// A document's exact bytes and its signature file's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub bytes: Vec<u8>,
    pub signature: Vec<u8>,
}

/// The signed evidence for one release: a build's `.hub\` folder (ADR 0004), or
/// what the hub downloads before installing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// Root versions 1 to at least the one that signed `key_auth`, in order,
    /// at most [`state::MAX_ROOTS`].
    pub roots: Vec<Signed>,
    /// The release key's authorisation (`key-auth.json`).
    pub key_auth: Signed,
    /// The release record (`release.json`).
    pub record: Signed,
}

/// Where a piece of trust state came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Embedded,
    Anchor,
    Checkpoint,
    Evidence,
}

/// Why release metadata or a launch was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrustError {
    #[error("couldn't read or write the {from:?} trust state: {message}")]
    Store { from: Source, message: String },
    #[error("the {what} from the {from:?} is invalid: {error}")]
    Document {
        from: Source,
        what: &'static str,
        error: DocumentError,
    },
    #[error("the {what}'s signature: {error}")]
    Signature { what: &'static str, error: SigError },
    #[error("root version {version} from the {from:?} doesn't match this hub's root history")]
    RootNotInHistory { from: Source, version: u64 },
    #[error(
        "root version {version} from the {from:?} isn't signed by the previous root and itself: {error}"
    )]
    RootSignature {
        from: Source,
        version: u64,
        error: SigError,
    },
    #[error(
        "root version {version} from the {from:?} drops an epoch, changes its key, or moves its status backwards"
    )]
    RootTransition { from: Source, version: u64 },
    #[error("root version {version} from the {from:?} can't be reached from a known root")]
    RootUnverified { from: Source, version: u64 },
    #[error("two different, validly signed roots claim version {version}")]
    RootConflict { version: u64 },
    #[error(
        "the evidence must carry every root version from 1 to the one that signed the key authorisation"
    )]
    EvidenceRoots,
    #[error("the release key isn't authorised for that epoch")]
    KeyNotAuthorised,
    #[error("the release record's key or epoch differs from its key authorisation")]
    KeyMismatch,
    #[error("the release key may not sign for this product or channel")]
    OutOfScope,
    #[error(
        "the key authorisation is signed by a superseded root key; new releases need one from the current root key"
    )]
    StaleKeyAuthorisation,
    #[error("the updated checkpoint would exceed the limits it is read with")]
    CheckpointLimit,
    #[error("the release key's epoch was retired; it signs no new releases")]
    EpochRetired,
    #[error("the release key's epoch was revoked")]
    EpochRevoked,
    #[error("the signed record is for another product, channel or platform")]
    WrongTrack,
    #[error("the {0} was issued in the future")]
    FutureIssue(&'static str),
    #[error("the {0} has expired")]
    Expired(&'static str),
    #[error("position {position:?} is below the accepted floor {floor:?}")]
    BelowFloor { floor: Position, position: Position },
    /// The build needs something this hub doesn't have yet. Nothing is wrong
    /// with the build: updating the hub is the only fix.
    #[error("this build needs BuildMed Hub {needed} or newer, and this is {hub}")]
    HubTooOld { needed: HubVersion, hub: HubVersion },
    #[error("the build descriptor doesn't match the release record's digest and size")]
    DescriptorMismatch,
}

/// A release record that passed every check for new metadata, and whose
/// position has been recorded in the user's checkpoint. It matches the
/// requested product, channel and platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedRelease {
    record: ReleaseRecord,
    /// Exactly the evidence that was checked, so activation keeps what was
    /// accepted and nothing else (#77).
    evidence: Evidence,
}

impl AcceptedRelease {
    pub fn record(&self) -> &ReleaseRecord {
        &self.record
    }

    /// The signed evidence this release was accepted on.
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }
}

/// An installed build whose signed evidence checks out for launching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorisedLaunch {
    record: ReleaseRecord,
    descriptor: BuildDescriptor,
}

impl AuthorisedLaunch {
    pub fn record(&self) -> &ReleaseRecord {
        &self.record
    }

    /// The build descriptor, authenticated through the record.
    pub fn descriptor(&self) -> &BuildDescriptor {
        &self.descriptor
    }
}

/// An installed build whose signed evidence proves it was signed under the
/// BuildMed trust chain, returned **only** by
/// [`Trust::verify_managed_evidence`] for uninstall (#22).
///
/// Unlike [`AuthorisedLaunch`], this may represent a build whose signing
/// epoch was later revoked (so a player can still uninstall it). It is a
/// distinct type so revoked evidence can never reach launch or repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedManaged {
    record: ReleaseRecord,
    descriptor: BuildDescriptor,
}

impl VerifiedManaged {
    pub fn record(&self) -> &ReleaseRecord {
        &self.record
    }

    /// The build descriptor, authenticated through the record.
    pub fn descriptor(&self) -> &BuildDescriptor {
        &self.descriptor
    }
}

/// The engine's trust decisions, over the embedded values and a store.
pub struct Trust<S> {
    embedded: Embedded,
    store: S,
    hub: HubVersion,
}

#[derive(Clone, Copy)]
enum Mode {
    Accept {
        now: u64,
    },
    Launch,
    /// Verifying that a product folder on disk was genuinely signed by
    /// BuildMed so it may be uninstalled (#22): checks the root chain, key
    /// authorisation, release signature and descriptor, even if the epoch was
    /// later retired or revoked.
    Managed,
}

impl<S: TrustStore> Trust<S> {
    pub fn new(embedded: Embedded, store: S) -> Self {
        Self {
            embedded,
            store,
            hub: HubVersion::current(),
        }
    }

    /// For tests: judges as another hub version would.
    #[doc(hidden)]
    pub fn as_hub(mut self, hub: HubVersion) -> Self {
        self.hub = hub;
        self
    }

    /// Refuses a build whose signed record asks for a newer hub, to install,
    /// start or repair. Uninstalling it is still allowed.
    fn check_hub(&self, record: &ReleaseRecord) -> Result<(), TrustError> {
        let needed = record.min_hub_version();
        if self.hub < needed {
            return Err(TrustError::HubTooOld {
                needed,
                hub: self.hub,
            });
        }
        Ok(())
    }

    /// Checks release metadata before it is installed or updated to, at Unix
    /// time `now`, and raises the user's floor to its position.
    pub fn accept(
        &self,
        expected: &Track,
        evidence: &Evidence,
        now: u64,
    ) -> Result<AcceptedRelease, TrustError> {
        let (record, mut local) = self.judge(evidence, Mode::Accept { now })?;
        if &track(&record) != expected {
            return Err(TrustError::WrongTrack);
        }
        self.check_hub(&record)?;
        local.kept.raise_position(expected, record.position());
        self.save(&mut local)?;
        Ok(AcceptedRelease {
            record,
            evidence: evidence.clone(),
        })
    }

    /// Checks an installed build's evidence and descriptor before launching.
    /// Expiry, retired epochs and the floor don't count (ADR 0004).
    pub fn authorise_launch(
        &self,
        evidence: &Evidence,
        descriptor: &[u8],
    ) -> Result<AuthorisedLaunch, TrustError> {
        let (record, descriptor) =
            self.verify_build_evidence(evidence, descriptor, Mode::Launch)?;
        Ok(AuthorisedLaunch { record, descriptor })
    }

    /// Checks that an installed build's evidence and descriptor were genuinely
    /// signed under the trust chain, so uninstall (#22) can verify a managed
    /// product folder before deleting its files.
    ///
    /// Revoked epochs are accepted **only here** (for deleting descriptor-
    /// listed files by handle), never for launching or repairing: the distinct
    /// [`VerifiedManaged`] return type cannot be passed to launch or repair.
    pub fn verify_managed_evidence(
        &self,
        evidence: &Evidence,
        descriptor: &[u8],
    ) -> Result<VerifiedManaged, TrustError> {
        let (record, descriptor) =
            self.verify_build_evidence(evidence, descriptor, Mode::Managed)?;
        Ok(VerifiedManaged { record, descriptor })
    }

    fn verify_build_evidence(
        &self,
        evidence: &Evidence,
        descriptor: &[u8],
        mode: Mode,
    ) -> Result<(ReleaseRecord, BuildDescriptor), TrustError> {
        let (record, _) = self.judge(evidence, mode)?;
        // Before the descriptor: a newer build may have one in a format this
        // hub can't read, and that isn't damage that a repair would fix.
        if matches!(mode, Mode::Launch) {
            self.check_hub(&record)?;
        }
        let expected = record.descriptor();
        let digest = Blake3Digest::from(*blake3::hash(descriptor).as_bytes());
        if descriptor.len() as u64 != expected.size() || digest != expected.blake3() {
            return Err(TrustError::DescriptorMismatch);
        }
        let descriptor =
            BuildDescriptor::parse(descriptor).map_err(|error| TrustError::Document {
                from: Source::Evidence,
                what: "build descriptor",
                error,
            })?;
        Ok((record, descriptor))
    }

    /// Learns a build's root chain: every root that verifies forward is kept
    /// in the user's checkpoint. [`Trust::authorise_launch`] does this first;
    /// call it alone when the rest of a build's evidence can't even be read,
    /// so a revocation the build carries is still learnt (ADR 0004, "A newer
    /// root found at launch is kept").
    pub fn learn_roots(&self, roots: &[Signed]) -> Result<(), TrustError> {
        self.learn(roots).map(|_| ())
    }

    fn learn(&self, roots: &[Signed]) -> Result<Local<'_>, TrustError> {
        let mut local = self.load()?;
        if roots.is_empty() || roots.len() > state::MAX_ROOTS {
            return Err(TrustError::EvidenceRoots);
        }
        // A root that is malformed, out of place or fails to verify stops the
        // walk, but the versions before it are kept: a revocation they carry
        // is learnt either way (ADR 0004, "A newer root found at launch is kept").
        let mut parsed = Vec::with_capacity(roots.len());
        let mut failed = None;
        for (i, signed) in roots.iter().enumerate() {
            match parse_roots(Source::Evidence, std::slice::from_ref(signed)) {
                Ok(mut one) => {
                    let root = one.pop().expect("one root parsed");
                    if root.root.version() != i as u64 + 1 {
                        failed = Some(TrustError::EvidenceRoots);
                        break;
                    }
                    parsed.push(root);
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let added = if parsed.is_empty() {
            Ok(())
        } else {
            local.chain.add(Source::Evidence, parsed)
        };
        self.save(&mut local)?;
        added?;
        if let Some(e) = failed {
            return Err(e);
        }
        // The anchor's root may be reached through the evidence's roots.
        let anchored = local
            .chain
            .add(Source::Anchor, std::mem::take(&mut local.anchor_roots));
        self.save(&mut local)?;
        anchored?;
        // The checkpoint has seen a newer root than this hub can now reach:
        // the hub was downgraded. Fail closed until it is updated.
        if local.saved.root_version > local.chain.newest().version() {
            return Err(TrustError::RootUnverified {
                from: Source::Checkpoint,
                version: local.saved.root_version,
            });
        }
        Ok(local)
    }

    /// The checks both questions share. Roots learnt from the evidence are
    /// saved before anything about the release is judged.
    fn judge(
        &self,
        evidence: &Evidence,
        mode: Mode,
    ) -> Result<(ReleaseRecord, Local<'_>), TrustError> {
        // Learn the evidence's roots first, whatever the verdict (ADR 0004).
        let local = self.learn(&evidence.roots)?;

        let key_auth = KeyAuthorisation::parse(&evidence.key_auth.bytes)
            .map_err(|error| doc(Source::Evidence, "key authorisation", error))?;
        if key_auth.root_version() > evidence.roots.len() as u64 {
            return Err(TrustError::EvidenceRoots);
        }
        let signer = &local.chain.roots[&key_auth.root_version()].root;
        sig::verify(
            signer.key(),
            Purpose::KeyAuth,
            &evidence.key_auth.bytes,
            &evidence.key_auth.signature,
        )
        .map_err(|error| TrustError::Signature {
            what: "key authorisation",
            error,
        })?;
        let listed = signer
            .epoch(key_auth.epoch())
            .is_some_and(|e| e.key == *key_auth.key() && e.status == EpochStatus::Authorised);
        if !listed {
            return Err(TrustError::KeyNotAuthorised);
        }

        sig::verify(
            key_auth.key(),
            Purpose::Release,
            &evidence.record.bytes,
            &evidence.record.signature,
        )
        .map_err(|error| TrustError::Signature {
            what: "release record",
            error,
        })?;
        let record = ReleaseRecord::parse(&evidence.record.bytes)
            .map_err(|error| doc(Source::Evidence, "release record", error))?;
        if record.key_id() != key_auth.key().key_id() || record.position().epoch != key_auth.epoch()
        {
            return Err(TrustError::KeyMismatch);
        }
        if !key_auth.products().contains(record.product())
            || !key_auth.channels().contains(record.channel())
        {
            return Err(TrustError::OutOfScope);
        }

        // Whether the epoch may still be used is read from the newest local
        // root and every revocation known locally, not from the build's chain.
        let newest = local.chain.newest();
        let entry = newest
            .epoch(key_auth.epoch())
            .filter(|e| e.key == *key_auth.key())
            .ok_or(TrustError::KeyNotAuthorised)?;
        if !matches!(mode, Mode::Managed)
            && (entry.status == EpochStatus::Revoked || local.floors.revoked.contains(&entry.epoch))
        {
            return Err(TrustError::EpochRevoked);
        }

        if let Mode::Accept { now } = mode {
            if entry.status == EpochStatus::Retired {
                return Err(TrustError::EpochRetired);
            }
            // New metadata needs an authorisation from the current root key,
            // so a superseded (perhaps leaked) root key can't widen a scope or
            // extend an expiry.
            if signer.key() != newest.key() {
                return Err(TrustError::StaleKeyAuthorisation);
            }
            // Learn verified revocations even if the clock is behind. Only
            // new installs/updates depend on the clock, never offline launch.
            if local.chain.roots.values().any(|r| r.root.issued_at() > now) {
                return Err(TrustError::FutureIssue("root"));
            }
            if key_auth.issued_at() > now {
                return Err(TrustError::FutureIssue("key authorisation"));
            }
            if record.issued_at() > now {
                return Err(TrustError::FutureIssue("release record"));
            }
            if now >= newest.expires_at() {
                return Err(TrustError::Expired("root"));
            }
            if now >= key_auth.expires_at() {
                return Err(TrustError::Expired("key authorisation"));
            }
            if now >= record.expires_at() {
                return Err(TrustError::Expired("release record"));
            }
            if let Some(&floor) = local.floors.positions.get(&track(&record))
                && record.position() < floor
            {
                return Err(TrustError::BelowFloor {
                    floor,
                    position: record.position(),
                });
            }
        }
        Ok((record, local))
    }

    /// Reads the three sources and verifies every root they hold.
    fn load(&self) -> Result<Local<'_>, TrustError> {
        let guard = store_result(Source::Checkpoint, self.store.lock_checkpoint())?;
        let anchor = store_result(Source::Anchor, self.store.read_anchor())?
            .map(|bytes| Anchor::parse(&bytes).map_err(|e| doc(Source::Anchor, "anchor", e)))
            .transpose()?;
        let checkpoint = store_result(Source::Checkpoint, guard.read_checkpoint())?
            .map(|bytes| {
                Checkpoint::parse(&bytes).map_err(|e| doc(Source::Checkpoint, "checkpoint", e))
            })
            .transpose()?
            .unwrap_or_default();

        let mut chain = Chain::new(&self.embedded)?;
        let stored = |from, roots: &[StoredRoot]| {
            let signed: Vec<Signed> = roots
                .iter()
                .map(|r| Signed {
                    bytes: r.json.clone().into_bytes(),
                    signature: r.sig.clone().into_bytes(),
                })
                .collect();
            parse_roots(from, &signed)
        };
        // Roots at or below the embedded version are settled by the embedded
        // history, so a checkpoint copy of one (perhaps a fork a hub update
        // has since replaced) is ignored; the next save drops it.
        let embedded_version = self.embedded.root_version();
        let above: Vec<Parsed> = stored(Source::Checkpoint, &checkpoint.roots)?
            .into_iter()
            .filter(|p| p.root.version() > embedded_version)
            .collect();
        chain.add(Source::Checkpoint, above)?;
        let mut floors = self.embedded.floors.clone();
        let mut anchor_roots = Vec::new();
        if let Some(anchor) = &anchor {
            anchor_roots = stored(Source::Anchor, std::slice::from_ref(&anchor.root))?;
            floors.raise(&anchor.floors);
        }
        floors.raise(&checkpoint.floors);
        Ok(Local {
            guard,
            chain,
            anchor_roots,
            floors,
            kept: checkpoint.floors.clone(),
            kept_root_version: checkpoint.root_version,
            embedded_version,
            saved: checkpoint,
        })
    }

    /// Writes the checkpoint if this run learnt something it doesn't hold: a
    /// root above the embedded one (with its version and the epochs it
    /// revokes, which outlive its bytes once a hub update embeds it), or a
    /// higher position. Values already in the embedded set or the anchor
    /// aren't copied into it.
    fn save(&self, local: &mut Local<'_>) -> Result<(), TrustError> {
        let newest = local.chain.newest();
        if newest.version() > local.embedded_version {
            local.kept.revoked.extend(
                newest
                    .epochs()
                    .iter()
                    .filter(|e| e.status == EpochStatus::Revoked)
                    .map(|e| e.epoch),
            );
            local.kept_root_version = local.kept_root_version.max(newest.version());
        }
        let next = Checkpoint {
            root_version: local.kept_root_version,
            roots: local
                .chain
                .roots
                .range(local.embedded_version + 1..)
                .map(|(_, v)| v.stored.clone())
                .collect(),
            floors: local.kept.clone(),
        };
        if next == local.saved {
            return Ok(());
        }
        // Never write a checkpoint the next run would refuse to read.
        let bytes = next.to_bytes();
        if Checkpoint::parse(&bytes).is_err() {
            return Err(TrustError::CheckpointLimit);
        }
        store_result(Source::Checkpoint, local.guard.replace_checkpoint(&bytes))?;
        local.saved = next;
        Ok(())
    }
}

fn track(record: &ReleaseRecord) -> Track {
    Track {
        product: record.product().clone(),
        channel: record.channel().clone(),
        os: record.os(),
        arch: record.arch(),
    }
}

/// Local trust state, merged from the three sources.
struct Local<'a> {
    guard: Box<dyn LockedCheckpoint + 'a>,
    chain: Chain,
    /// The anchor's root, verified once the evidence's roots are in.
    anchor_roots: Vec<Parsed>,
    /// Every source merged: the positions and revocations to judge by.
    floors: Floors,
    /// The checkpoint's own floors, raised by what this run accepts.
    kept: Floors,
    /// The highest root version any run of this user's hub has verified.
    kept_root_version: u64,
    embedded_version: u64,
    /// The checkpoint as read, so an unchanged one isn't rewritten.
    saved: Checkpoint,
}

/// A parsed root and the exact text it came from.
struct Parsed {
    root: Root,
    stored: StoredRoot,
}

/// Every root verified so far, by version: those at or below the embedded
/// version by hash, those above it by walking forward one version at a time.
struct Chain {
    history: Vec<Blake3Digest>,
    roots: BTreeMap<u64, Parsed>,
}

impl Chain {
    fn new(embedded: &Embedded) -> Result<Self, TrustError> {
        let mut chain = Self {
            history: embedded.history.clone(),
            roots: BTreeMap::new(),
        };
        let root = Root::parse(embedded.root.json.as_bytes())
            .map_err(|e| doc(Source::Embedded, "root", e))?;
        chain.roots.insert(
            root.version(),
            Parsed {
                root,
                stored: embedded.root.clone(),
            },
        );
        Ok(chain)
    }

    fn newest(&self) -> &Root {
        &self
            .roots
            .values()
            .next_back()
            .expect("the embedded root")
            .root
    }

    /// Verifies `roots` from `from` and adds them. Every root must verify.
    fn add(&mut self, from: Source, mut roots: Vec<Parsed>) -> Result<(), TrustError> {
        roots.sort_by_key(|p| p.root.version());
        for p in roots {
            let version = p.root.version();
            if let Some(have) = self.roots.get(&version)
                && have.stored.json == p.stored.json
            {
                // Already verified, but every copy must carry valid
                // signatures, because evidence is copied into builds.
                if version > self.history.len() as u64 {
                    let previous = &self.roots[&(version - 1)].root;
                    verify_rotation(previous, &p).map_err(|error| TrustError::RootSignature {
                        from,
                        version,
                        error,
                    })?;
                }
                continue;
            }
            if version <= self.history.len() as u64 {
                let hash = Blake3Digest::from(*blake3::hash(p.stored.json.as_bytes()).as_bytes());
                if self.history[version as usize - 1] != hash {
                    return Err(TrustError::RootNotInHistory { from, version });
                }
            } else {
                let previous = &self
                    .roots
                    .get(&(version - 1))
                    .ok_or(TrustError::RootUnverified { from, version })?
                    .root;
                verify_rotation(previous, &p).map_err(|error| TrustError::RootSignature {
                    from,
                    version,
                    error,
                })?;
                if !previous.may_precede(&p.root) {
                    return Err(TrustError::RootTransition { from, version });
                }
                if self.roots.contains_key(&version) {
                    return Err(TrustError::RootConflict { version });
                }
            }
            self.roots.insert(version, p);
        }
        Ok(())
    }
}

/// A new root is signed by the previous root's key, then by its own:
/// exactly two signature blocks, in that order (ADR 0003, ADR 0005).
fn verify_rotation(previous: &Root, next: &Parsed) -> Result<(), SigError> {
    let json = next.stored.json.as_bytes();
    match sig::blocks(next.stored.sig.as_bytes())?.as_slice() {
        [old, new] => {
            sig::verify_block(previous.key(), Purpose::Root, json, old)?;
            sig::verify_block(next.root.key(), Purpose::Root, json, new)
        }
        _ => Err(SigError::Encoding),
    }
}

fn parse_roots(from: Source, roots: &[Signed]) -> Result<Vec<Parsed>, TrustError> {
    roots
        .iter()
        .map(|s| {
            let root = Root::parse(&s.bytes).map_err(|e| doc(from, "root", e))?;
            if s.signature.len() > sig::MAX_SIGNATURE_FILE_LEN {
                return Err(TrustError::RootSignature {
                    from,
                    version: root.version(),
                    error: SigError::Encoding,
                });
            }
            // Root::parse proved the JSON is UTF-8.
            let json = String::from_utf8(s.bytes.clone()).expect("JSON is UTF-8");
            let sig =
                String::from_utf8(s.signature.clone()).map_err(|_| TrustError::RootSignature {
                    from,
                    version: root.version(),
                    error: SigError::Encoding,
                })?;
            Ok(Parsed {
                root,
                stored: StoredRoot { json, sig },
            })
        })
        .collect()
}

fn store_result<T>(from: Source, result: io::Result<T>) -> Result<T, TrustError> {
    result.map_err(|e| TrustError::Store {
        from,
        message: e.to_string(),
    })
}

fn doc(from: Source, what: &'static str, error: DocumentError) -> TrustError {
    TrustError::Document { from, what, error }
}
