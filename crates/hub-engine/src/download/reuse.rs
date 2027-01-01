//! Chunks that an installed build already has, so an update or a switch of
//! version downloads only what changed (#20).
//!
//! Nothing here is trusted. The build's folder is writable by any local user,
//! so a chunk read from it is checked against the new build's signed
//! descriptor like one that was downloaded, and fetched if it doesn't match.

use std::collections::HashMap;
use std::sync::Arc;

use crate::descriptor::{BuildDescriptor, ChunkRef};
use crate::digest::Blake3Digest;

/// Reads `length` bytes at `offset` of the installed file with this index in
/// its descriptor.
type Read = dyn Fn(usize, u64, usize) -> Option<Vec<u8>> + Send + Sync;

/// An installed build to take chunks from.
#[derive(Clone)]
pub struct Reuse {
    /// Where each chunk is, by its digest.
    places: Arc<HashMap<Blake3Digest, (usize, ChunkRef)>>,
    read: Arc<Read>,
}

impl std::fmt::Debug for Reuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Reuse({} chunks)", self.places.len())
    }
}

impl Reuse {
    pub(crate) fn new(
        installed: &BuildDescriptor,
        read: impl Fn(usize, u64, usize) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        let mut places = HashMap::new();
        for (file, entry) in installed.files().iter().enumerate() {
            for chunk in entry.chunks() {
                places
                    .entry(chunk.blake3())
                    .or_insert_with(|| (file, chunk.clone()));
            }
        }
        Self {
            places: Arc::new(places),
            read: Arc::new(read),
        }
    }

    /// Whether the installed build says it has `chunk`.
    pub(crate) fn has(&self, chunk: &ChunkRef) -> bool {
        self.places.contains_key(&chunk.blake3())
    }

    /// The bytes of `chunk`, if they are there and right.
    pub(crate) fn chunk(&self, chunk: &ChunkRef) -> Option<Vec<u8>> {
        let (file, place) = self.places.get(&chunk.blake3())?;
        if place.length() != chunk.length() {
            return None;
        }
        let bytes = (self.read)(*file, place.offset(), place.length() as usize)?;
        let right = bytes.len() as u64 == chunk.length()
            && Blake3Digest::from(*blake3::hash(&bytes).as_bytes()) == chunk.blake3();
        right.then_some(bytes)
    }
}
