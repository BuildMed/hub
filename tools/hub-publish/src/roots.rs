//! Checks a root history as a new hub would: from root 1 on, with every
//! signature and every change of key.

use std::io;

use hub_engine::trust::sig::{Purpose, verify as verify_signature};
use hub_engine::trust::{Embedded, LockedCheckpoint, Root, Signed, Trust, TrustStore};
use serde_json::json;

// Each check is a fresh walk from root 1. This PC's own state is never used.
struct Fresh;

impl TrustStore for Fresh {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(Fresh))
    }
}

impl LockedCheckpoint for Fresh {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn replace_checkpoint(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

/// Checks `roots`, versions 1 to n in order.
pub fn verify(roots: &[Signed]) -> Result<(), String> {
    let first = roots.first().ok_or("there is no root")?;
    let initial = Root::parse(&first.bytes).map_err(|e| format!("roots/1.json: {e}"))?;
    verify_signature(initial.key(), Purpose::Root, &first.bytes, &first.signature)
        .map_err(|e| format!("roots/1.sig doesn't verify with root 1's key: {e}"))?;
    let text = |bytes| std::str::from_utf8(bytes).map_err(|e| e.to_string());
    let start = json!({
        "schema": 1,
        "root_history": [blake3::hash(&first.bytes).to_hex().to_string()],
        "root": {"json": text(&first.bytes)?, "sig": text(&first.signature)?},
        "positions": [],
        "revoked_epochs": [],
    });
    let start = Embedded::parse(start.to_string().as_bytes()).map_err(|e| e.to_string())?;
    Trust::new(start, Fresh)
        .learn_roots(roots)
        .map_err(|e| format!("the root history: {e}"))
}
