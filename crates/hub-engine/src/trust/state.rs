//! The three local sources of trust state (ADR 0004, "Who advances trust
//! state"; ADR 0005, "Trust state files"): the values embedded in the hub
//! release, the machine anchor and the per-user checkpoint.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{EpochStatus, Root, sig};
use crate::digest::Blake3Digest;
use crate::error::{DocumentError, Problem, Versioned, invalid, parse_json};
use crate::id::{Channel, ProductId};
use crate::record::{Arch, Os, Position};

/// The trust state files' schema version.
pub const STATE_SCHEMA: u64 = 1;
/// The largest trust state file the hub reads, in bytes.
pub const MAX_STATE_LEN: usize = 4 * 1024 * 1024;
/// The most tracks one state file may hold.
pub const MAX_TRACKS: usize = 4096;
/// The most roots one state file may hold.
pub const MAX_ROOTS: usize = 1024;

/// What a release position is kept for: one product, channel and platform.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Track {
    pub product: ProductId,
    pub channel: Channel,
    pub os: Os,
    pub arch: Arch,
}

/// A root as stored: its exact JSON text and its signature file's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredRoot {
    pub json: String,
    pub sig: String,
}

/// The fields every source holds: revoked epochs and the highest accepted
/// position per track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Floors {
    pub revoked: BTreeSet<u64>,
    pub positions: BTreeMap<Track, Position>,
}

impl Floors {
    /// Raises `self` to the higher of the two, track by track, and adds the revocations.
    pub fn raise(&mut self, other: &Floors) {
        self.revoked.extend(&other.revoked);
        for (track, &position) in &other.positions {
            self.raise_position(track, position);
        }
    }

    pub fn raise_position(&mut self, track: &Track, position: Position) {
        let slot = self.positions.entry(track.clone()).or_insert(position);
        *slot = (*slot).max(position);
    }

    fn raw_positions(&self) -> Vec<RawPosition> {
        self.positions
            .iter()
            .map(|(t, p)| RawPosition {
                product: t.product.as_str().to_owned(),
                channel: t.channel.as_str().to_owned(),
                os: t.os,
                arch: t.arch,
                epoch: p.epoch,
                sequence: p.sequence,
            })
            .collect()
    }

    fn include_revocations(&mut self, root: &Root) {
        self.revoked.extend(
            root.epochs()
                .iter()
                .filter(|e| e.status == EpochStatus::Revoked)
                .map(|e| e.epoch),
        );
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawPosition {
    product: String,
    channel: String,
    os: Os,
    arch: Arch,
    epoch: u64,
    sequence: u64,
}

fn parse_floors(revoked: &[u64], positions: &[RawPosition]) -> Result<Floors, DocumentError> {
    let mut floors = Floors::default();
    for (i, &epoch) in revoked.iter().enumerate() {
        if floors.revoked.last().is_some_and(|&p| p >= epoch) {
            return Err(invalid(
                format!("revoked_epochs[{i}]"),
                Problem::NotAscending,
            ));
        }
        floors.revoked.insert(epoch);
    }
    if positions.len() > MAX_TRACKS {
        return Err(invalid("positions", Problem::OutOfRange));
    }
    for (i, p) in positions.iter().enumerate() {
        let track = Track {
            product: ProductId::parse(&p.product)
                .map_err(|e| invalid(format!("positions[{i}].product"), e))?,
            channel: Channel::parse(&p.channel)
                .map_err(|e| invalid(format!("positions[{i}].channel"), e))?,
            os: p.os,
            arch: p.arch,
        };
        let position = Position {
            epoch: p.epoch,
            sequence: p.sequence,
        };
        if floors.positions.insert(track, position).is_some() {
            return Err(invalid(format!("positions[{i}]"), Problem::Duplicate));
        }
    }
    Ok(floors)
}

/// The values embedded in a hub release: the hash of every root version so
/// far, the newest root itself, and the revocations and positions it ships.
#[derive(Debug, Clone)]
pub struct Embedded {
    pub(crate) history: Vec<Blake3Digest>,
    pub(crate) root: StoredRoot,
    pub(crate) floors: Floors,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEmbedded {
    schema: u64,
    root_history: Vec<String>,
    root: StoredRoot,
    revoked_epochs: Vec<u64>,
    positions: Vec<RawPosition>,
}

impl Versioned for RawEmbedded {
    fn schema(&self) -> u64 {
        self.schema
    }
}

impl Embedded {
    /// Parses the embedded values. The newest root must hash to the last
    /// history entry; its version is the history's length.
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawEmbedded = parse_json(bytes, MAX_STATE_LEN, STATE_SCHEMA)?;
        if raw.root_history.is_empty() || raw.root_history.len() > MAX_ROOTS {
            return Err(invalid("root_history", Problem::OutOfRange));
        }
        let history = raw
            .root_history
            .iter()
            .enumerate()
            .map(|(i, h)| {
                Blake3Digest::parse_hex(h)
                    .ok_or_else(|| invalid(format!("root_history[{i}]"), Problem::Digest))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let newest = super::documents::Root::parse(raw.root.json.as_bytes())
            .map_err(|_| invalid("root.json", Problem::Root))?;
        let hash = Blake3Digest::from(*blake3::hash(raw.root.json.as_bytes()).as_bytes());
        if newest.version() != history.len() as u64 || history.last() != Some(&hash) {
            return Err(invalid("root", Problem::Root));
        }
        Ok(Self {
            history,
            root: raw.root,
            floors: parse_floors(&raw.revoked_epochs, &raw.positions)?,
        })
    }

    /// The newest root version this hub release knows.
    pub fn root_version(&self) -> u64 {
        self.history.len() as u64
    }

    /// Installer only. None means the machine already has a later root.
    /// A present but empty, corrupt or conflicting anchor is never a reset.
    pub fn raised_anchor(&self, existing: Option<&[u8]>) -> Result<Option<Vec<u8>>, DocumentError> {
        let mut floors = self.floors.clone();
        floors.include_revocations(&self.root.signed_root()?);
        if let Some(bytes) = existing {
            let old = Anchor::parse(bytes)?;
            let root = old.root.signed_root()?;
            if root.version() > self.root_version() {
                return Ok(None);
            }
            // Root::parse rejects zero. Older versions, including those
            // skipped by this update, are pinned by their exact JSON bytes.
            let digest = Blake3Digest::from(*blake3::hash(old.root.json.as_bytes()).as_bytes());
            if self.history[root.version() as usize - 1] != digest {
                return Err(invalid("root", Problem::Root));
            }
            floors.include_revocations(&root);
            floors.raise(&old.floors);
        }
        let raw = RawAnchor {
            schema: STATE_SCHEMA,
            root: self.root.clone(),
            revoked_epochs: floors.revoked.iter().copied().collect(),
            positions: floors.raw_positions(),
        };
        let bytes = serde_json::to_vec(&raw).expect("an anchor always serialises");
        // Two individually readable sets can exceed the byte or track limit together.
        Anchor::parse(&bytes)?;
        Ok(Some(bytes))
    }
}

impl StoredRoot {
    // History pins the document. Also check its signature file before copying
    // it. Only the newest key is present, so check the block count and the
    // self-signature. The full rotation chain is checked at publication.
    fn signed_root(&self) -> Result<Root, DocumentError> {
        let bad = || invalid("root.sig", Problem::Root);
        let root = Root::parse(self.json.as_bytes())?;
        let blocks = sig::blocks(self.sig.as_bytes()).map_err(|_| bad())?;
        let own = match blocks.as_slice() {
            [own] if root.version() == 1 => own,
            [_, own] if root.version() > 1 => own,
            _ => return Err(bad()),
        };
        sig::verify_block(root.key(), sig::Purpose::Root, self.json.as_bytes(), own)
            .map_err(|_| bad())?;
        Ok(root)
    }
}

/// The machine anchor (`%ProgramData%\BuildMed\Hub\trust\anchor.json`),
/// written only by the elevated installer from embedded values.
#[derive(Debug, Clone)]
pub(crate) struct Anchor {
    pub root: StoredRoot,
    pub floors: Floors,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawAnchor {
    schema: u64,
    root: StoredRoot,
    revoked_epochs: Vec<u64>,
    positions: Vec<RawPosition>,
}

impl Versioned for RawAnchor {
    fn schema(&self) -> u64 {
        self.schema
    }
}

impl Anchor {
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawAnchor = parse_json(bytes, MAX_STATE_LEN, STATE_SCHEMA)?;
        Ok(Self {
            root: raw.root,
            floors: parse_floors(&raw.revoked_epochs, &raw.positions)?,
        })
    }
}

/// A user's checkpoint (`%LOCALAPPDATA%\org.buildmed.hub\trust\checkpoint.json`):
/// the anchor's fields plus every root version above the embedded one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    /// The highest root version this user's hub has verified; 0 if none
    /// above an embedded one. A hub that can't reach it was downgraded.
    pub root_version: u64,
    pub roots: Vec<StoredRoot>,
    pub floors: Floors,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawCheckpoint {
    schema: u64,
    root_version: u64,
    roots: Vec<StoredRoot>,
    revoked_epochs: Vec<u64>,
    positions: Vec<RawPosition>,
}

impl Versioned for RawCheckpoint {
    fn schema(&self) -> u64 {
        self.schema
    }
}

impl Checkpoint {
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawCheckpoint = parse_json(bytes, MAX_STATE_LEN, STATE_SCHEMA)?;
        if raw.roots.len() > MAX_ROOTS {
            return Err(invalid("roots", Problem::OutOfRange));
        }
        Ok(Self {
            floors: parse_floors(&raw.revoked_epochs, &raw.positions)?,
            root_version: raw.root_version,
            roots: raw.roots,
        })
    }

    /// The checkpoint's bytes, in the form [`Checkpoint::parse`] reads.
    pub fn to_bytes(&self) -> Vec<u8> {
        let raw = RawCheckpoint {
            schema: STATE_SCHEMA,
            root_version: self.root_version,
            roots: self.roots.clone(),
            revoked_epochs: self.floors.revoked.iter().copied().collect(),
            positions: self.floors.raw_positions(),
        };
        serde_json::to_vec_pretty(&raw).expect("a checkpoint always serialises")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checkpoint(edit: impl FnOnce(&mut serde_json::Value)) -> Result<Checkpoint, DocumentError> {
        let mut v = json!({
            "schema": 1, "root_version": 0, "roots": [], "revoked_epochs": [1, 3],
            "positions": [
                {"product": "hub-test-app", "channel": "stable", "os": "windows",
                 "arch": "x86_64", "epoch": 1, "sequence": 4},
            ],
        });
        edit(&mut v);
        Checkpoint::parse(&serde_json::to_vec(&v).unwrap())
    }

    #[test]
    fn a_checkpoint_round_trips() {
        let c = checkpoint(|_| ()).unwrap();
        assert_eq!(Checkpoint::parse(&c.to_bytes()).unwrap(), c);
    }

    #[test]
    fn a_checkpoint_refuses_duplicates_and_disorder() {
        assert!(checkpoint(|v| v["revoked_epochs"] = json!([3, 1])).is_err());
        assert!(checkpoint(|v| v["revoked_epochs"] = json!([1, 1])).is_err());
        assert!(
            checkpoint(|v| {
                let p = v["positions"][0].clone();
                v["positions"].as_array_mut().unwrap().push(p);
            })
            .is_err()
        );
        assert!(checkpoint(|v| v["positions"][0]["product"] = json!("Hub")).is_err());
        assert!(checkpoint(|v| v["extra"] = json!(1)).is_err());
    }

    #[test]
    fn raising_takes_the_higher_position_and_the_union() {
        let mut a = checkpoint(|_| ()).unwrap().floors;
        let b = checkpoint(|v| {
            v["revoked_epochs"] = json!([2]);
            v["positions"][0]["epoch"] = json!(0);
            v["positions"][0]["sequence"] = json!(99);
        })
        .unwrap()
        .floors;
        a.raise(&b);
        assert_eq!(a.revoked.iter().copied().collect::<Vec<_>>(), [1, 2, 3]);
        let p = *a.positions.values().next().unwrap();
        assert_eq!((p.epoch, p.sequence), (1, 4));
    }
}
