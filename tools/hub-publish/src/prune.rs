//! Retention (#16; ADR 0002, "Retention"): which chunks and descriptors in
//! the bucket no supported release needs any more.
//!
//! [`plan`] only reads. It lists the bucket and reads every track's current
//! record and history, then **keeps** for each track:
//! - the current record (`release.json`);
//! - the newest [`Policy::keep_per_track`] records in `history/`;
//! - every record whose expiry, plus [`Policy::grace_days`], hasn't passed. A
//!   hub accepts a record only before it expires, and a paused download
//!   fetches the current record again when it resumes, so a download in
//!   progress refers to a record inside this window.
//!
//! Every descriptor a kept record names, and every chunk those descriptors
//! list, is kept. Of the rest, only objects under `chunks/` and
//! `descriptors/` are ever deleted, and only once they are older than
//! [`Policy::min_age_days`], so a publish whose record isn't up yet keeps
//! its objects. Records, roots, key authorisations and anything unknown are
//! never deleted. A record or descriptor that can't be read stops the plan:
//! nothing is deleted on a guess.
//!
//! [`apply`] deletes a plan's objects only after taking the bucket lock and
//! planning again: an object is deleted only if the new plan still lists it
//! with the same size.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use hub_engine::descriptor::BuildDescriptor;
use hub_engine::record::{MAX_DESCRIPTOR_LEN, MAX_RECORD_LEN, Position, ReleaseRecord};
use serde::{Deserialize, Serialize};

use crate::store::{Listed, ObjectStore, StoreError};
use crate::upload::{BucketLock, LOCK_KEY, UploadError};

/// The bucket size the plan aims under, ADR 0003's storage budget (the free
/// tier is 10 GB).
pub const TARGET_BYTES: u64 = 8_000_000_000;

/// How long a plan may wait before it is applied.
pub const PLAN_MAX_AGE_SECS: u64 = 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub keep_per_track: usize,
    pub grace_days: u64,
    pub min_age_days: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            keep_per_track: 2,
            grace_days: 14,
            min_age_days: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deletion {
    pub key: String,
    pub size: u64,
}

/// A dry run: what would be deleted, and why the rest stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema: u64,
    pub created_at: u64,
    pub policy: Policy,
    pub objects: usize,
    pub bucket_bytes: u64,
    pub bytes_after: u64,
    /// Whether the bucket would end under [`TARGET_BYTES`]. If not, keep
    /// fewer releases per track (`--keep`), or publish less.
    pub under_target: bool,
    /// The kept records, as `<track prefix>@<epoch>-<sequence>`.
    pub kept_releases: Vec<String>,
    pub delete: Vec<Deletion>,
}

#[derive(Debug)]
pub enum PruneError {
    Store(StoreError),
    /// Something in the bucket can't be read, so nothing is deleted.
    Unreadable {
        key: String,
        why: String,
    },
    Plan(String),
    Lock(UploadError),
}

impl fmt::Display for PruneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(e) => write!(f, "{e}"),
            Self::Unreadable { key, why } => {
                write!(
                    f,
                    "{key}: {why}; nothing is planned for deletion until it is fixed"
                )
            }
            Self::Plan(why) => f.write_str(why),
            Self::Lock(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PruneError {}

impl From<StoreError> for PruneError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

fn unreadable(key: &str, why: impl Into<String>) -> PruneError {
    PruneError::Unreadable {
        key: key.to_owned(),
        why: why.into(),
    }
}

/// `releases/<product>/<channel>/<os>-<arch>` and the rest of `key`, if
/// `key` is under a track.
fn split_track(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("releases/")?;
    let mut idx = "releases/".len();
    let mut parts = rest.splitn(4, '/');
    for _ in 0..3 {
        idx += parts.next()?.len() + 1;
    }
    let tail = parts.next()?;
    Some((&key[..idx - 1], tail))
}

fn read_record(store: &dyn ObjectStore, key: &str) -> Result<ReleaseRecord, PruneError> {
    let bytes = store
        .get(key, MAX_RECORD_LEN as u64)?
        .ok_or_else(|| unreadable(key, "was listed, then missing"))?;
    ReleaseRecord::parse(&bytes)
        .map_err(|e| unreadable(key, format!("isn't a release record ({e})")))
}

/// Plans a prune of `store` at `now` (Unix seconds). Only reads.
pub fn plan(store: &dyn ObjectStore, policy: Policy, now: u64) -> Result<Plan, PruneError> {
    let listed = store.list("")?;
    let by_key: BTreeMap<&str, &Listed> = listed.iter().map(|l| (l.key.as_str(), l)).collect();

    // Every track's records.
    let mut tracks: BTreeMap<&str, (Option<ReleaseRecord>, Vec<ReleaseRecord>)> = BTreeMap::new();
    for l in &listed {
        let Some((track, tail)) = split_track(&l.key) else {
            continue;
        };
        if tail == "release.json" {
            tracks.entry(track).or_default().0 = Some(read_record(store, &l.key)?);
        } else if let Some(name) = tail
            .strip_prefix("history/")
            .and_then(|n| n.strip_suffix(".json"))
        {
            let record = read_record(store, &l.key)?;
            let p = record.position();
            if format!("{}-{}", p.epoch, p.sequence) != name {
                return Err(unreadable(
                    &l.key,
                    "is signed for another position than its name",
                ));
            }
            tracks.entry(track).or_default().1.push(record);
        }
    }

    let grace = policy.grace_days.saturating_mul(86_400);
    let mut kept_releases = Vec::new();
    let mut descriptors: BTreeSet<String> = BTreeSet::new();
    for (track, (current, mut history)) in tracks {
        history.sort_by_key(|r| std::cmp::Reverse(r.position()));
        let mut kept: BTreeMap<Position, &ReleaseRecord> = BTreeMap::new();
        if let Some(c) = &current {
            kept.insert(c.position(), c);
        }
        for (i, r) in history.iter().enumerate() {
            if i < policy.keep_per_track || r.expires_at().saturating_add(grace) >= now {
                kept.insert(r.position(), r);
            }
        }
        for (p, r) in kept {
            kept_releases.push(format!("{track}@{}-{}", p.epoch, p.sequence));
            descriptors.insert(r.descriptor().blake3().to_string());
        }
    }

    let mut keep: BTreeSet<String> = BTreeSet::new();
    for hex in &descriptors {
        let key = format!("descriptors/{hex}");
        if !by_key.contains_key(key.as_str()) {
            return Err(unreadable(
                &key,
                "is named by a kept release but isn't in the bucket",
            ));
        }
        let bytes = store
            .get(&key, MAX_DESCRIPTOR_LEN as u64)?
            .ok_or_else(|| unreadable(&key, "was listed, then missing"))?;
        if blake3::hash(&bytes).to_hex().as_str() != hex {
            return Err(unreadable(&key, "doesn't hash to its name"));
        }
        let descriptor = BuildDescriptor::parse(&bytes)
            .map_err(|e| unreadable(&key, format!("isn't a build descriptor ({e})")))?;
        for file in descriptor.files() {
            for c in file.chunks() {
                keep.insert(format!("chunks/{}", c.blake3()));
            }
        }
        keep.insert(key);
    }

    let min_age = policy.min_age_days.saturating_mul(86_400);
    let mut delete = Vec::new();
    let bucket_bytes: u64 = listed.iter().map(|l| l.size).sum();
    let mut bytes_after = bucket_bytes;
    for l in &listed {
        let prunable = l.key.starts_with("chunks/") || l.key.starts_with("descriptors/");
        if !prunable || keep.contains(&l.key) || l.key == LOCK_KEY {
            continue;
        }
        if l.last_modified.saturating_add(min_age) > now {
            continue;
        }
        bytes_after -= l.size;
        delete.push(Deletion {
            key: l.key.clone(),
            size: l.size,
        });
    }
    Ok(Plan {
        schema: 1,
        created_at: now,
        policy,
        objects: listed.len(),
        bucket_bytes,
        bytes_after,
        under_target: bytes_after < TARGET_BYTES,
        kept_releases,
        delete,
    })
}

/// What [`apply`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub deleted: usize,
    pub bytes_freed: u64,
    /// Planned deletions the fresh plan no longer allowed.
    pub skipped: Vec<String>,
}

/// Deletes what `reviewed` lists and a fresh plan, made under the bucket
/// lock, still lists with the same size.
pub fn apply(store: &dyn ObjectStore, reviewed: &Plan, now: u64) -> Result<Applied, PruneError> {
    if reviewed.schema != 1 {
        return Err(PruneError::Plan("the plan has an unknown schema".into()));
    }
    if reviewed.created_at > now + 300 || now - reviewed.created_at.min(now) > PLAN_MAX_AGE_SECS {
        return Err(PruneError::Plan(
            "the plan is more than a day old (or from the future); plan again and review it".into(),
        ));
    }
    let _lock = BucketLock::acquire(store, "prune", now).map_err(PruneError::Lock)?;
    let fresh = plan(store, reviewed.policy, now)?;
    let allowed: BTreeMap<&str, u64> = fresh
        .delete
        .iter()
        .map(|d| (d.key.as_str(), d.size))
        .collect();
    let mut out = Applied {
        deleted: 0,
        bytes_freed: 0,
        skipped: Vec::new(),
    };
    for d in &reviewed.delete {
        if allowed.get(d.key.as_str()) != Some(&d.size) {
            out.skipped.push(d.key.clone());
            continue;
        }
        store.delete(&d.key)?;
        out.deleted += 1;
        out.bytes_freed += d.size;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_track_keys() {
        assert_eq!(
            split_track("releases/p/c/windows-x86_64/history/1-2.json"),
            Some(("releases/p/c/windows-x86_64", "history/1-2.json"))
        );
        assert_eq!(
            split_track("releases/p/c/windows-x86_64/release.json"),
            Some(("releases/p/c/windows-x86_64", "release.json"))
        );
        assert_eq!(split_track("releases/p/c"), None);
        assert_eq!(split_track("chunks/aa"), None);
    }
}
