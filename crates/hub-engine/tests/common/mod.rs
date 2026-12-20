//! A test-only minisign signer, built on `ed25519-compact` and `blake2`, so the
//! trust tests can make keys and signed documents at run time. Seeds are
//! derived from labels with BLAKE3; no key material is stored in the repo.
//! The pinned vectors in `tests/vectors/trust/` were made with `rsign2`, an
//! independent minisign implementation, so this signer is checked against it.

#![allow(dead_code)]

pub mod publish;
pub mod server;
pub mod temp;

use blake2::{Blake2b512, Digest};
use ed25519_compact::{KeyPair, Seed};

pub struct TestKey {
    pair: KeyPair,
    /// Minisign's key number, little-endian, as stored in `.pub` and `.sig` files.
    keynum: [u8; 8],
}

impl TestKey {
    pub fn new(label: &str) -> Self {
        let seed = *blake3::hash(format!("hub-engine test key: {label}").as_bytes()).as_bytes();
        let keynum: [u8; 8] = blake3::hash(label.as_bytes()).as_bytes()[..8]
            .try_into()
            .unwrap();
        Self {
            pair: KeyPair::from_seed(Seed::new(seed)),
            keynum,
        }
    }

    /// A different key that claims `other`'s key ID, as anyone making a
    /// minisign key can.
    pub fn spoofing(label: &str, other: &TestKey) -> Self {
        Self {
            keynum: other.keynum,
            ..Self::new(label)
        }
    }

    /// The public key as the second line of a minisign `.pub` file.
    pub fn public(&self) -> String {
        let mut bin = b"Ed".to_vec();
        bin.extend_from_slice(&self.keynum);
        bin.extend_from_slice(self.pair.pk.as_ref());
        base64(&bin)
    }

    /// The key ID as minisign displays it: 16 uppercase hex digits, key number reversed.
    pub fn key_id(&self) -> String {
        self.keynum
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect()
    }

    /// A pre-hashed (`ED`) minisign signature block over `bytes`.
    pub fn sign(&self, bytes: &[u8], trusted_comment: &str) -> String {
        self.sign_with(b"ED", bytes, trusted_comment)
    }

    /// A legacy (`Ed`, not pre-hashed) minisign signature block.
    pub fn sign_legacy(&self, bytes: &[u8], trusted_comment: &str) -> String {
        self.sign_with(b"Ed", bytes, trusted_comment)
    }

    fn sign_with(&self, alg: &[u8; 2], bytes: &[u8], trusted_comment: &str) -> String {
        let message = if alg == b"ED" {
            Blake2b512::digest(bytes).to_vec()
        } else {
            bytes.to_vec()
        };
        let sig = self.pair.sk.sign(&message, None);
        let mut bin = alg.to_vec();
        bin.extend_from_slice(&self.keynum);
        bin.extend_from_slice(sig.as_ref());
        let global = self
            .pair
            .sk
            .sign([sig.as_ref(), trusted_comment.as_bytes()].concat(), None);
        format!(
            "untrusted comment: signature from a hub-engine test key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            base64(&bin),
            base64(global.as_ref())
        )
    }
}

pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.len();
        let v = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= n {
                out.push(ABC[(v >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---- A test publisher: roots, key authorisations, release records ----

use std::cell::RefCell;
use std::io;

use hub_engine::trust::{Evidence, LockedCheckpoint, Signed, TrustStore};
use serde_json::{Value, json};

pub const RECORD: &[u8] = include_bytes!("../vectors/release-record.json");
pub const DESCRIPTOR: &[u8] = include_bytes!("../vectors/build-descriptor.json");
/// Between the vector record's issue time and its expiry.
pub const NOW: u64 = 1_797_600_000;
pub const LATER: u64 = 1_830_000_000;

pub const ROOT: &str = "buildmed-hub/root/1";
pub const KEY_AUTH: &str = "buildmed-hub/key-auth/1";
pub const RELEASE: &str = "buildmed-hub/release/1";

pub fn signed(bytes: impl Into<Vec<u8>>, signature: impl Into<Vec<u8>>) -> Signed {
    Signed {
        bytes: bytes.into(),
        signature: signature.into(),
    }
}

/// One root version: its key and its epochs as (epoch, release key, status).
pub fn root_json(version: u64, key: &TestKey, epochs: &[(u64, &TestKey, &str)]) -> String {
    let epochs: Vec<Value> = epochs
        .iter()
        .map(|(epoch, k, status)| json!({"epoch": epoch, "key": k.public(), "status": status}))
        .collect();
    serde_json::to_string_pretty(&json!({
        "schema": 1,
        "version": version,
        "issued_at": NOW - 1000,
        "expires_at": LATER,
        "key": key.public(),
        "epochs": epochs,
    }))
    .unwrap()
}

/// Signs a root: version 1 by its own key; later versions by the previous
/// root's key, then by their own.
pub fn sign_root(json: &str, previous: Option<&TestKey>, own: &TestKey) -> Signed {
    let mut sig = String::new();
    if let Some(previous) = previous {
        sig.push_str(&previous.sign(json.as_bytes(), ROOT));
    }
    sig.push_str(&own.sign(json.as_bytes(), ROOT));
    signed(json, sig)
}

pub fn key_auth_json(root_version: u64, epoch: u64, key: &TestKey) -> Value {
    json!({
        "schema": 1,
        "root_version": root_version,
        "epoch": epoch,
        "key": key.public(),
        "products": ["hub-test-app"],
        "channels": ["stable"],
        "issued_at": NOW - 1000,
        "expires_at": LATER,
    })
}

pub fn sign_value(value: &Value, key: &TestKey, purpose: &str) -> Signed {
    let bytes = serde_json::to_vec_pretty(value).unwrap();
    let sig = key.sign(&bytes, purpose);
    signed(bytes, sig)
}

/// The vector record, re-keyed to `key` at (epoch, sequence).
pub fn record_value(key: &TestKey, epoch: u64, sequence: u64) -> Value {
    let mut value: Value = serde_json::from_slice(RECORD).unwrap();
    value["key_id"] = json!(key.key_id());
    value["epoch"] = json!(epoch);
    value["sequence"] = json!(sequence);
    value
}

/// A publisher with a root history and release keys, all made from labels.
pub struct Publisher {
    pub root_keys: Vec<TestKey>,
    pub roots: Vec<Signed>,
}

impl Publisher {
    /// Root version 1, signed by `root-1`, authorising epoch 1 for `release-1`.
    pub fn new() -> Self {
        let mut p = Self {
            root_keys: Vec::new(),
            roots: Vec::new(),
        };
        p.push_root("root-1", &[(1, "release-1", "authorised")]);
        p
    }

    /// Adds the next root version, signed by the previous root key and `key_label`.
    pub fn push_root(&mut self, key_label: &str, epochs: &[(u64, &str, &str)]) -> &Signed {
        let own = TestKey::new(key_label);
        let keys: Vec<TestKey> = epochs.iter().map(|(_, k, _)| TestKey::new(k)).collect();
        let epochs: Vec<(u64, &TestKey, &str)> = epochs
            .iter()
            .zip(&keys)
            .map(|((e, _, s), k)| (*e, k, *s))
            .collect();
        let version = self.roots.len() as u64 + 1;
        let json = root_json(version, &own, &epochs);
        let root = sign_root(&json, self.root_keys.last(), &own);
        self.root_keys.push(own);
        self.roots.push(root);
        self.roots.last().unwrap()
    }

    /// The embedded values of a hub release that knows roots 1..=`upto`.
    pub fn embedded(&self, upto: usize, revoked: &[u64], positions: Value) -> Vec<u8> {
        let history: Vec<String> = self.roots[..upto]
            .iter()
            .map(|r| blake3::hash(&r.bytes).to_hex().to_string())
            .collect();
        serde_json::to_vec(&json!({
            "schema": 1,
            "root_history": history,
            "root": stored(&self.roots[upto - 1]),
            "revoked_epochs": revoked,
            "positions": positions,
        }))
        .unwrap()
    }

    /// A machine anchor holding root `version`.
    pub fn anchor(&self, version: usize, revoked: &[u64], positions: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": 1,
            "root": stored(&self.roots[version - 1]),
            "revoked_epochs": revoked,
            "positions": positions,
        }))
        .unwrap()
    }

    /// Evidence for a record at (epoch, sequence) signed by `release_label`,
    /// authorised by root `auth_root`, carrying roots 1..=`roots_upto`.
    pub fn evidence(
        &self,
        release_label: &str,
        epoch: u64,
        sequence: u64,
        auth_root: usize,
        roots_upto: usize,
    ) -> Evidence {
        let release = TestKey::new(release_label);
        let auth = key_auth_json(auth_root as u64, epoch, &release);
        self.evidence_with(
            &release,
            auth,
            record_value(&release, epoch, sequence),
            auth_root,
            roots_upto,
        )
    }

    pub fn evidence_with(
        &self,
        release: &TestKey,
        auth: Value,
        record: Value,
        auth_root: usize,
        roots_upto: usize,
    ) -> Evidence {
        Evidence {
            roots: self.roots[..roots_upto].to_vec(),
            key_auth: sign_value(&auth, &self.root_keys[auth_root - 1], KEY_AUTH),
            record: sign_value(&record, release, RELEASE),
        }
    }
}

pub fn stored(root: &Signed) -> Value {
    json!({
        "json": String::from_utf8(root.bytes.clone()).unwrap(),
        "sig": String::from_utf8(root.signature.clone()).unwrap(),
    })
}

pub fn test_track() -> hub_engine::trust::Track {
    hub_engine::trust::Track {
        product: hub_engine::id::ProductId::parse("hub-test-app").unwrap(),
        channel: hub_engine::id::Channel::parse("stable").unwrap(),
        os: hub_engine::record::Os::Windows,
        arch: hub_engine::record::Arch::X86_64,
    }
}

pub fn position(epoch: u64, sequence: u64) -> Value {
    json!({
        "product": "hub-test-app",
        "channel": "stable",
        "os": "windows",
        "arch": "x86_64",
        "epoch": epoch,
        "sequence": sequence,
    })
}

/// An in-memory trust store: the anchor is read-only, the checkpoint is replaced whole.
#[derive(Default)]
pub struct MemStore {
    pub anchor: Option<Vec<u8>>,
    pub checkpoint: RefCell<Option<Vec<u8>>>,
    pub writes: RefCell<usize>,
}

impl TrustStore for &MemStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.anchor.clone())
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(*self))
    }
}

impl LockedCheckpoint for &MemStore {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.checkpoint.borrow().clone())
    }

    fn replace_checkpoint(&self, bytes: &[u8]) -> io::Result<()> {
        *self.writes.borrow_mut() += 1;
        *self.checkpoint.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }
}

/// A release accepted by `Trust::accept` whose record points at `descriptor`
/// (its `{blake3, size}` field), as the download engine requires.
pub fn accepted_release(descriptor: Value) -> hub_engine::trust::AcceptedRelease {
    let p = Publisher::new();
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 1);
    record["descriptor"] = descriptor;
    let evidence = p.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    let store = MemStore::default();
    let embedded = hub_engine::trust::Embedded::parse(&p.embedded(1, &[], json!([]))).unwrap();
    hub_engine::trust::Trust::new(embedded, &store)
        .accept(&test_track(), &evidence, NOW)
        .unwrap()
}
