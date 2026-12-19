//! The two signed trust documents (ADR 0005): root metadata, signed by the
//! product root key, and a release key's authorisation, signed by a root.

use serde::Deserialize;

use crate::error::{DocumentError, Problem, Versioned, invalid, parse_json};
use crate::id::{Channel, ProductId};
use crate::trust::sig::PublicKey;

/// The trust documents' schema version.
pub const TRUST_SCHEMA: u64 = 1;
/// The largest root or key authorisation the hub reads, in bytes.
pub const MAX_TRUST_DOC_LEN: usize = 64 * 1024;
/// The most epochs one root may list.
pub const MAX_EPOCHS: usize = 1024;
/// The most products or channels one key authorisation may name.
pub const MAX_SCOPE: usize = 256;

/// A release-key epoch's status. It only moves forward: authorised, then
/// retired, then revoked; or straight to revoked (ADR 0003, "Recovery").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EpochStatus {
    /// Its key may sign new releases.
    Authorised,
    /// Normal rotation: no new releases, but its builds still launch.
    Retired,
    /// Leaked key: its builds don't launch.
    Revoked,
}

/// One epoch a root lists: its number, its release key and its status. The
/// full key is bound, not just its ID: a minisign key ID is chosen by whoever
/// makes the key, so an ID alone proves nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Epoch {
    pub epoch: u64,
    pub key: PublicKey,
    pub status: EpochStatus,
}

/// Root metadata whose every field passed its check. Its signatures are
/// checked separately, when the root is walked to (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    version: u64,
    issued_at: u64,
    expires_at: u64,
    key: PublicKey,
    epochs: Vec<Epoch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoot {
    schema: u64,
    version: u64,
    issued_at: u64,
    expires_at: u64,
    key: String,
    epochs: Vec<RawEpoch>,
}

impl Versioned for RawRoot {
    fn schema(&self) -> u64 {
        self.schema
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEpoch {
    epoch: u64,
    key: String,
    status: EpochStatus,
}

impl Root {
    /// Parses and checks a root's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawRoot = parse_json(bytes, MAX_TRUST_DOC_LEN, TRUST_SCHEMA)?;
        if raw.version == 0 {
            return Err(invalid("version", Problem::OutOfRange));
        }
        if raw.expires_at <= raw.issued_at {
            return Err(invalid("expires_at", Problem::OutOfRange));
        }
        let key = PublicKey::parse(&raw.key).map_err(|_| invalid("key", Problem::PublicKey))?;
        if raw.epochs.len() > MAX_EPOCHS {
            return Err(invalid("epochs", Problem::OutOfRange));
        }
        let mut epochs: Vec<Epoch> = Vec::with_capacity(raw.epochs.len());
        for (i, e) in raw.epochs.into_iter().enumerate() {
            let key = PublicKey::parse(&e.key)
                .map_err(|_| invalid(format!("epochs[{i}].key"), Problem::PublicKey))?;
            // Ascending epochs, one key per epoch: one spelling for one meaning.
            if epochs.last().is_some_and(|p| p.epoch >= e.epoch) {
                return Err(invalid(format!("epochs[{i}].epoch"), Problem::NotAscending));
            }
            if epochs
                .iter()
                .any(|p| p.key.key_id() == key.key_id() || p.key.key_bytes() == key.key_bytes())
            {
                return Err(invalid(format!("epochs[{i}].key"), Problem::Duplicate));
            }
            epochs.push(Epoch {
                epoch: e.epoch,
                key,
                status: e.status,
            });
        }
        Ok(Self {
            version: raw.version,
            issued_at: raw.issued_at,
            expires_at: raw.expires_at,
            key,
            epochs,
        })
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    /// After this time, in Unix seconds, no new release metadata is accepted
    /// under this root. It never blocks launching.
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }

    /// This version's root key.
    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    /// Every epoch ever authorised, in ascending order.
    pub fn epochs(&self) -> &[Epoch] {
        &self.epochs
    }

    /// The entry for `epoch`, if this root lists it.
    pub fn epoch(&self, epoch: u64) -> Option<&Epoch> {
        self.epochs
            .binary_search_by_key(&epoch, |e| e.epoch)
            .ok()
            .map(|i| &self.epochs[i])
    }

    /// Whether `next` may follow this root: it keeps every epoch with the
    /// same key, no status moves backwards (ADR 0004), and any epoch it adds
    /// is numbered above every epoch already listed.
    pub(crate) fn may_precede(&self, next: &Root) -> bool {
        let highest = self.epochs.last().map(|e| e.epoch);
        next.version == self.version + 1
            && self.epochs.iter().all(|old| {
                next.epoch(old.epoch)
                    .is_some_and(|new| new.key == old.key && new.status >= old.status)
            })
            && next
                .epochs
                .iter()
                .filter(|e| self.epoch(e.epoch).is_none())
                .all(|e| highest.is_none_or(|h| e.epoch > h))
    }
}

/// A release key's authorisation, signed by one root version: the key, its
/// epoch, the products and channels it may sign for, and its expiry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAuthorisation {
    root_version: u64,
    epoch: u64,
    key: PublicKey,
    products: Vec<ProductId>,
    channels: Vec<Channel>,
    issued_at: u64,
    expires_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeyAuth {
    schema: u64,
    root_version: u64,
    epoch: u64,
    key: String,
    products: Vec<String>,
    channels: Vec<String>,
    issued_at: u64,
    expires_at: u64,
}

impl Versioned for RawKeyAuth {
    fn schema(&self) -> u64 {
        self.schema
    }
}

impl KeyAuthorisation {
    /// Parses and checks a key authorisation's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawKeyAuth = parse_json(bytes, MAX_TRUST_DOC_LEN, TRUST_SCHEMA)?;
        if raw.root_version == 0 {
            return Err(invalid("root_version", Problem::OutOfRange));
        }
        if raw.expires_at <= raw.issued_at {
            return Err(invalid("expires_at", Problem::OutOfRange));
        }
        let key = PublicKey::parse(&raw.key).map_err(|_| invalid("key", Problem::PublicKey))?;
        Ok(Self {
            root_version: raw.root_version,
            epoch: raw.epoch,
            key,
            products: scope("products", &raw.products, ProductId::parse)?,
            channels: scope("channels", &raw.channels, Channel::parse)?,
            issued_at: raw.issued_at,
            expires_at: raw.expires_at,
        })
    }

    /// The root version whose key signed this authorisation.
    pub fn root_version(&self) -> u64 {
        self.root_version
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The release key it authorises.
    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    pub fn products(&self) -> &[ProductId] {
        &self.products
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    /// After this time, in Unix seconds, the key signs no new accepted
    /// releases. It never blocks launching.
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

/// A non-empty, strictly ascending list of IDs.
fn scope<T: Ord, E: Into<Problem>>(
    field: &str,
    raw: &[String],
    parse: impl Fn(&str) -> Result<T, E>,
) -> Result<Vec<T>, DocumentError> {
    if raw.is_empty() || raw.len() > MAX_SCOPE {
        return Err(invalid(field, Problem::OutOfRange));
    }
    let mut out: Vec<T> = Vec::with_capacity(raw.len());
    for (i, item) in raw.iter().enumerate() {
        let id = parse(item).map_err(|e| invalid(format!("{field}[{i}]"), e))?;
        if out.last().is_some_and(|p| *p >= id) {
            return Err(invalid(format!("{field}[{i}]"), Problem::NotAscending));
        }
        out.push(id);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const KEY: &str = "RWQoRAjTfrGIo6cNZn29MT5V28XQcmZha/UtkwhJioFVeRvcBV3/Mw91";
    // Three more well-formed Ed25519 minisign public keys, key IDs 1, 2 and 3.
    const K1: &str = "RWQBAAAAAAAAAGZyDkFzE0ZaoHzHf5S41pwI4k2RzI5oYUdxsDdpFRTQ";
    const K2: &str = "RWQCAAAAAAAAAH6Fc8oZsQrpK7UgxoUjv5O8bjDz5VDK3wdBtvYsC3jS";
    const K3: &str = "RWQDAAAAAAAAAPMH0oSvb3CqfFdOrP3zGcI1HBzoqAeYiKbnQ7LWJjmq";

    fn root(edit: impl FnOnce(&mut Value)) -> Result<Root, DocumentError> {
        let mut v = json!({
            "schema": 1, "version": 2, "issued_at": 10, "expires_at": 20, "key": KEY,
            "epochs": [
                {"epoch": 1, "key": K1, "status": "retired"},
                {"epoch": 2, "key": K2, "status": "authorised"},
            ],
        });
        edit(&mut v);
        Root::parse(&serde_json::to_vec(&v).unwrap())
    }

    fn key_auth(edit: impl FnOnce(&mut Value)) -> Result<KeyAuthorisation, DocumentError> {
        let mut v = json!({
            "schema": 1, "root_version": 2, "epoch": 2, "key": KEY,
            "products": ["hub-test-app", "medsim"], "channels": ["stable"],
            "issued_at": 10, "expires_at": 20,
        });
        edit(&mut v);
        KeyAuthorisation::parse(&serde_json::to_vec(&v).unwrap())
    }

    fn field(r: Result<impl std::fmt::Debug, DocumentError>) -> String {
        match r {
            Err(DocumentError::Invalid { field, .. }) => field,
            other => panic!("expected an invalid field, got {other:?}"),
        }
    }

    #[test]
    fn a_root_parses() {
        let r = root(|_| ()).unwrap();
        assert_eq!(r.version(), 2);
        assert_eq!(r.epoch(2).unwrap().status, EpochStatus::Authorised);
        assert!(r.epoch(3).is_none());
        assert_eq!(r.key().key_id().to_string(), "A388B17ED3084428");
    }

    #[test]
    fn a_root_refuses_odd_shapes() {
        assert_eq!(field(root(|v| v["version"] = json!(0))), "version");
        assert_eq!(field(root(|v| v["expires_at"] = json!(10))), "expires_at");
        assert_eq!(field(root(|v| v["key"] = json!("RWQ"))), "key");
        assert_eq!(
            field(root(|v| v["epochs"][1]["epoch"] = json!(1))),
            "epochs[1].epoch"
        );
        assert_eq!(
            field(root(|v| v["epochs"][1]["key"] = json!(K1))),
            "epochs[1].key"
        );
        assert_eq!(
            field(root(|v| v["epochs"][1]["key"] = json!("RWQ"))),
            "epochs[1].key"
        );
        // K1's key bytes under another key ID.
        let k1_as_id_4 = "RWQEAAAAAAAAAGZyDkFzE0ZaoHzHf5S41pwI4k2RzI5oYUdxsDdpFRTQ";
        assert_eq!(
            field(root(|v| v["epochs"][1]["key"] = json!(k1_as_id_4))),
            "epochs[1].key"
        );
        assert!(matches!(
            root(|v| v["epochs"][0]["status"] = json!("Retired")),
            Err(DocumentError::Malformed(_))
        ));
        assert!(matches!(
            root(|v| v["mirror"] = json!(1)),
            Err(DocumentError::Malformed(_))
        ));
        assert_eq!(
            root(|v| v["schema"] = json!(2)).unwrap_err(),
            DocumentError::UnknownSchema(2)
        );
    }

    #[test]
    fn statuses_only_move_forward() {
        let r2 = root(|_| ()).unwrap();
        let r3 = |edit: fn(&mut Value)| {
            root(|v| {
                v["version"] = json!(3);
                edit(v)
            })
            .unwrap()
        };
        assert!(r2.may_precede(&r3(|_| ())));
        assert!(r2.may_precede(&r3(|v| v["epochs"][1]["status"] = json!("revoked"))));
        assert!(!r2.may_precede(&r3(|v| v["epochs"][0]["status"] = json!("authorised"))));
        assert!(!r2.may_precede(&r3(|v| {
            v["epochs"].as_array_mut().unwrap().remove(0);
        })));
        assert!(!r2.may_precede(&r3(|v| v["epochs"][1]["key"] = json!(K3))));
        assert!(r2.may_precede(&r3(|v| {
            v["epochs"]
                .as_array_mut()
                .unwrap()
                .push(json!({"epoch": 3, "key": K3, "status": "authorised"}));
        })));
        // A new epoch numbered below the ones already listed.
        assert!(!r2.may_precede(&r3(|v| {
            v["epochs"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"epoch": 0, "key": K3, "status": "authorised"}));
        })));
        assert!(!r2.may_precede(&root(|_| ()).unwrap()));
    }

    #[test]
    fn a_key_authorisation_parses() {
        let k = key_auth(|_| ()).unwrap();
        assert_eq!(k.root_version(), 2);
        assert_eq!(k.products().len(), 2);
        assert_eq!(k.channels()[0].as_str(), "stable");
    }

    #[test]
    fn a_key_authorisation_refuses_odd_shapes() {
        assert_eq!(
            field(key_auth(|v| v["root_version"] = json!(0))),
            "root_version"
        );
        assert_eq!(
            field(key_auth(|v| v["expires_at"] = json!(9))),
            "expires_at"
        );
        assert_eq!(field(key_auth(|v| v["products"] = json!([]))), "products");
        assert_eq!(
            field(key_auth(
                |v| v["products"] = json!(["medsim", "hub-test-app"])
            )),
            "products[1]"
        );
        assert_eq!(
            field(key_auth(|v| v["channels"] = json!(["Stable"]))),
            "channels[0]"
        );
        assert_eq!(field(key_auth(|v| v["key"] = json!(""))), "key");
    }
}
