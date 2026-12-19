//! `receipt.json`: which build of a product is active (ADR 0004, "Library and
//! product folders"). It sits in the user-writable Library, so it is
//! untrusted: it only says which `builds\<buildId>\` to check, and launching
//! authenticates that build's own `.hub\` evidence.

use serde::{Deserialize, Serialize};

use crate::digest::Blake3Digest;
use crate::error::{DocumentError, Problem, Versioned, invalid, parse_json};
use crate::id::{BuildId, ProductId};

/// The file's name in the product folder.
pub const RECEIPT_FILE: &str = "receipt.json";
/// The schema version this hub writes and reads.
pub const RECEIPT_SCHEMA: u64 = 1;
/// The largest receipt read.
pub const MAX_RECEIPT_LEN: usize = 64 * 1024;
/// The longest path a receipt or the index holds, in bytes.
pub const MAX_STORED_PATH_LEN: usize = 32 * 1024;

/// A product's receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    product: ProductId,
    path: String,
    volume: String,
    build: BuildId,
    descriptor: Blake3Digest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReceipt {
    schema: u64,
    product: String,
    path: String,
    volume: String,
    build: String,
    descriptor: String,
}

impl Versioned for RawReceipt {
    fn schema(&self) -> u64 {
        self.schema
    }
}

pub(crate) fn check_stored_text(field: &str, text: &str) -> Result<(), DocumentError> {
    if text.is_empty() || text.len() > MAX_STORED_PATH_LEN || text.chars().any(char::is_control) {
        return Err(invalid(field, Problem::Text));
    }
    Ok(())
}

impl Receipt {
    pub fn new(
        product: ProductId,
        path: String,
        volume: String,
        build: BuildId,
        descriptor: Blake3Digest,
    ) -> Self {
        Self {
            product,
            path,
            volume,
            build,
            descriptor,
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawReceipt = parse_json(bytes, MAX_RECEIPT_LEN, RECEIPT_SCHEMA)?;
        check_stored_text("path", &raw.path)?;
        check_stored_text("volume", &raw.volume)?;
        Ok(Self {
            product: ProductId::parse(&raw.product).map_err(|e| invalid("product", e))?,
            path: raw.path,
            volume: raw.volume,
            build: BuildId::parse(&raw.build).map_err(|e| invalid("build", e))?,
            descriptor: Blake3Digest::parse_hex(&raw.descriptor)
                .ok_or_else(|| invalid("descriptor", Problem::Digest))?,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let raw = RawReceipt {
            schema: RECEIPT_SCHEMA,
            product: self.product.to_string(),
            path: self.path.clone(),
            volume: self.volume.clone(),
            build: self.build.to_string(),
            descriptor: self.descriptor.to_string(),
        };
        let mut bytes = serde_json::to_vec_pretty(&raw).expect("a receipt always serialises");
        bytes.push(b'\n');
        bytes
    }

    pub fn product(&self) -> &ProductId {
        &self.product
    }

    /// The product folder's canonical path when the receipt was written.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The ID of the volume the product folder was on.
    pub fn volume(&self) -> &str {
        &self.volume
    }

    /// The active build: `builds\<build>\`.
    pub fn build(&self) -> &BuildId {
        &self.build
    }

    /// The active build's descriptor digest. Untrusted: launching checks the
    /// build's own evidence.
    pub fn descriptor(&self) -> Blake3Digest {
        self.descriptor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Receipt {
        Receipt::new(
            ProductId::parse("hub-test-app").unwrap(),
            "C:\\Program Files\\BuildMed\\Library\\hub-test-app".into(),
            "00000000a1b2c3d4".into(),
            BuildId::parse("v2").unwrap(),
            Blake3Digest::from([7; 32]),
        )
    }

    #[test]
    fn a_receipt_round_trips() {
        let r = sample();
        assert_eq!(Receipt::parse(&r.to_bytes()).unwrap(), r);
    }

    #[test]
    fn a_bad_receipt_is_refused() {
        let good: serde_json::Value = serde_json::from_slice(&sample().to_bytes()).unwrap();
        let cases = [
            ("build", serde_json::json!("..")),
            ("product", serde_json::json!("MedSim")),
            ("descriptor", serde_json::json!("00")),
            ("path", serde_json::json!("")),
            ("volume", serde_json::json!("a\nb")),
        ];
        for (field, value) in cases {
            let mut v = good.clone();
            v[field] = value;
            let bytes = serde_json::to_vec(&v).unwrap();
            assert!(Receipt::parse(&bytes).is_err(), "{field}");
        }
        let mut extra = good.clone();
        extra["previous"] = serde_json::json!("v1");
        assert!(Receipt::parse(&serde_json::to_vec(&extra).unwrap()).is_err());
        assert!(Receipt::parse(&vec![b' '; MAX_RECEIPT_LEN + 1]).is_err());
    }
}
