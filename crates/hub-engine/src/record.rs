//! The release record (ADR 0002, "Release record"): signed, short-lived, and
//! naming one immutable build descriptor by digest and size.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::digest::{Blake3Digest, decode_hex};
use crate::error::{DocumentError, Problem, Versioned, check_text, invalid, parse_json};
use crate::id::{BuildId, Channel, ProductId};

/// The release record schema version this hub reads.
pub const RECORD_SCHEMA: u64 = 1;
/// The largest release record the hub reads, in bytes.
pub const MAX_RECORD_LEN: usize = 64 * 1024;
/// The largest build descriptor a record may name, in bytes.
pub const MAX_DESCRIPTOR_LEN: usize = 64 * 1024 * 1024;
/// The longest human-readable version, in characters.
pub const MAX_VERSION_LEN: usize = 128;

/// An operating system a build runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Windows,
    Macos,
    Linux,
}

/// A CPU architecture a build runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X86_64,
    Aarch64,
}

/// A release's place in the anti-rollback order: epoch first, then sequence
/// (ADR 0002, "Anti-rollback and offline use").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Position {
    pub epoch: u64,
    pub sequence: u64,
}

/// A minisign key ID: 8 bytes, written as 16 uppercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyId([u8; 8]);

impl KeyId {
    /// Parses exactly 16 uppercase hex digits.
    pub fn parse_hex(hex: &str) -> Option<Self> {
        decode_hex::<8>(hex, true).map(Self)
    }

    /// The ID's bytes in the order the hex is written. Minisign displays its
    /// little-endian key number reversed, so these are the bytes of a `.pub` or
    /// `.sig` key ID field in reverse order.
    pub fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02X}"))
    }
}

/// A hub version, `MAJOR.MINOR.PATCH` with no leading zeros and no suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HubVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl HubVersion {
    /// The hub this engine is built into: they share the workspace version.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("the workspace version is MAJOR.MINOR.PATCH")
    }

    /// Parses `MAJOR.MINOR.PATCH`.
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.').map(|part| {
            let canonical = !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            canonical.then(|| part.parse::<u64>().ok()).flatten()
        });
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for HubVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The build descriptor a record names: its digest and exact size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescriptorRef {
    blake3: Blake3Digest,
    size: u64,
}

impl DescriptorRef {
    /// The BLAKE3 digest of the descriptor's exact bytes.
    pub fn blake3(&self) -> Blake3Digest {
        self.blake3
    }

    /// The descriptor's exact size, from 1 to [`MAX_DESCRIPTOR_LEN`] bytes.
    pub fn size(&self) -> u64 {
        self.size
    }
}

/// A release record whose every field passed its check. Its signature is
/// checked first, over the exact bytes ([`crate::trust`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRecord {
    product: ProductId,
    channel: Channel,
    os: Os,
    arch: Arch,
    build_id: BuildId,
    version: String,
    key_id: KeyId,
    position: Position,
    issued_at: u64,
    expires_at: u64,
    min_hub_version: HubVersion,
    descriptor: DescriptorRef,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecord {
    schema: u64,
    product: String,
    channel: String,
    os: Os,
    arch: Arch,
    build_id: String,
    version: String,
    key_id: String,
    epoch: u64,
    sequence: u64,
    issued_at: u64,
    expires_at: u64,
    min_hub_version: String,
    descriptor: RawDescriptorRef,
}

impl Versioned for RawRecord {
    fn schema(&self) -> u64 {
        self.schema
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDescriptorRef {
    blake3: String,
    size: u64,
}

impl ReleaseRecord {
    /// Parses and checks a release record's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawRecord = parse_json(bytes, MAX_RECORD_LEN, RECORD_SCHEMA)?;
        check_text("version", &raw.version, MAX_VERSION_LEN)?;
        if raw.expires_at <= raw.issued_at {
            return Err(invalid("expires_at", Problem::OutOfRange));
        }
        if raw.descriptor.size == 0 || raw.descriptor.size > MAX_DESCRIPTOR_LEN as u64 {
            return Err(invalid("descriptor.size", Problem::OutOfRange));
        }
        Ok(Self {
            product: ProductId::parse(&raw.product).map_err(|e| invalid("product", e))?,
            channel: Channel::parse(&raw.channel).map_err(|e| invalid("channel", e))?,
            os: raw.os,
            arch: raw.arch,
            build_id: BuildId::parse(&raw.build_id).map_err(|e| invalid("build_id", e))?,
            version: raw.version,
            key_id: KeyId::parse_hex(&raw.key_id)
                .ok_or_else(|| invalid("key_id", Problem::KeyId))?,
            position: Position {
                epoch: raw.epoch,
                sequence: raw.sequence,
            },
            issued_at: raw.issued_at,
            expires_at: raw.expires_at,
            min_hub_version: HubVersion::parse(&raw.min_hub_version)
                .ok_or_else(|| invalid("min_hub_version", Problem::Version))?,
            descriptor: DescriptorRef {
                blake3: Blake3Digest::parse_hex(&raw.descriptor.blake3)
                    .ok_or_else(|| invalid("descriptor.blake3", Problem::Digest))?,
                size: raw.descriptor.size,
            },
        })
    }

    pub fn product(&self) -> &ProductId {
        &self.product
    }

    pub fn channel(&self) -> &Channel {
        &self.channel
    }

    pub fn os(&self) -> Os {
        self.os
    }

    pub fn arch(&self) -> Arch {
        self.arch
    }

    pub fn build_id(&self) -> &BuildId {
        &self.build_id
    }

    /// The human-readable version, for display only. The build ID identifies the build.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The release key that signed this record.
    pub fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// The (epoch, sequence) position used against rollback.
    pub fn position(&self) -> Position {
        self.position
    }

    /// When the record was issued, in Unix seconds.
    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    /// After this time, in Unix seconds, the record is no longer accepted as new
    /// release metadata. It never blocks launching (ADR 0002).
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }

    pub fn min_hub_version(&self) -> HubVersion {
        self.min_hub_version
    }

    pub fn descriptor(&self) -> DescriptorRef {
        self.descriptor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{DocumentError, Problem};
    use crate::id::IdError;
    use crate::path::PathError;
    use serde_json::{Value, json};

    const VECTOR: &[u8] = include_bytes!("../tests/vectors/release-record.json");

    fn with(edit: impl FnOnce(&mut Value)) -> Result<ReleaseRecord, DocumentError> {
        let mut value: Value = serde_json::from_slice(VECTOR).unwrap();
        edit(&mut value);
        ReleaseRecord::parse(&serde_json::to_vec(&value).unwrap())
    }

    fn problem(field: &str, edit: impl FnOnce(&mut Value)) -> Problem {
        match with(edit) {
            Err(DocumentError::Invalid { field: f, problem }) if f == field => problem,
            other => panic!("expected a problem with `{field}`, got {other:?}"),
        }
    }

    #[test]
    fn rejects_an_unknown_schema_version() {
        assert_eq!(
            with(|v| v["schema"] = json!(2)).unwrap_err(),
            DocumentError::UnknownSchema(2)
        );
        assert_eq!(
            with(|v| v["schema"] = json!(0)).unwrap_err(),
            DocumentError::UnknownSchema(0)
        );
    }

    #[test]
    fn rejects_a_record_without_a_schema_version() {
        let err = with(|v| drop(v.as_object_mut().unwrap().remove("schema"))).unwrap_err();
        assert!(matches!(err, DocumentError::Malformed(_)), "{err:?}");
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = with(|v| v["mirror"] = json!("https://example.com")).unwrap_err();
        assert!(matches!(err, DocumentError::Malformed(_)), "{err:?}");
    }

    #[test]
    fn rejects_duplicate_fields() {
        let doc = String::from_utf8(VECTOR.to_vec()).unwrap().replacen(
            "\"sequence\": 3,",
            "\"sequence\": 3, \"sequence\": 9,",
            1,
        );
        let err = ReleaseRecord::parse(doc.as_bytes()).unwrap_err();
        assert!(matches!(err, DocumentError::Malformed(_)), "{err:?}");
    }

    #[test]
    fn rejects_an_oversized_record_before_parsing() {
        let big = vec![b' '; MAX_RECORD_LEN + 1];
        assert_eq!(
            ReleaseRecord::parse(&big).unwrap_err(),
            DocumentError::TooLarge {
                len: MAX_RECORD_LEN + 1,
                max: MAX_RECORD_LEN
            }
        );
    }

    #[test]
    fn checks_the_product_id_against_the_path_rules() {
        assert_eq!(
            problem("product", |v| v["product"] = json!("con")),
            Problem::Id(IdError::Path(PathError::ReservedName))
        );
        assert_eq!(
            problem("product", |v| v["product"] = json!("../x")),
            Problem::Id(IdError::Path(PathError::ParentSegment))
        );
    }

    #[test]
    fn checks_the_build_id_and_channel() {
        assert_eq!(
            problem("build_id", |v| v["build_id"] = json!("b:x")),
            Problem::Id(IdError::Path(PathError::Drive))
        );
        assert_eq!(
            problem("channel", |v| v["channel"] = json!("Beta")),
            Problem::Id(IdError::Character)
        );
    }

    #[test]
    fn rejects_an_unknown_os_or_architecture() {
        assert!(matches!(
            with(|v| v["os"] = json!("Windows")),
            Err(DocumentError::Malformed(_))
        ));
        assert!(matches!(
            with(|v| v["arch"] = json!("x86")),
            Err(DocumentError::Malformed(_))
        ));
    }

    #[test]
    fn rejects_a_malformed_descriptor_digest() {
        let upper = "AF1349B9F5F9A1A6A0404DEA36DCC9499BCB25C9ADC112B7CC9A93CAE41F3262";
        assert_eq!(
            problem("descriptor.blake3", |v| v["descriptor"]["blake3"] =
                json!(upper)),
            Problem::Digest
        );
        assert_eq!(
            problem("descriptor.blake3", |v| v["descriptor"]["blake3"] =
                json!("af13")),
            Problem::Digest
        );
    }

    #[test]
    fn rejects_a_descriptor_size_out_of_bounds() {
        assert_eq!(
            problem("descriptor.size", |v| v["descriptor"]["size"] = json!(0)),
            Problem::OutOfRange
        );
        let over = MAX_DESCRIPTOR_LEN as u64 + 1;
        assert_eq!(
            problem("descriptor.size", |v| v["descriptor"]["size"] = json!(over)),
            Problem::OutOfRange
        );
    }

    #[test]
    fn rejects_a_malformed_key_id() {
        for bad in [
            "8f2a1c3d4e5b6a79",
            "8F2A1C3D4E5B6A",
            "8F2A1C3D4E5B6A79AA",
            "8F2A1C3D4E5B6AZ9",
        ] {
            assert_eq!(
                problem("key_id", |v| v["key_id"] = json!(bad)),
                Problem::KeyId,
                "{bad}"
            );
        }
    }

    #[test]
    fn rejects_a_malformed_minimum_hub_version() {
        for bad in ["1.2", "01.2.3", "1.2.3-beta", "1.2.3.4", "v1.2.3", ""] {
            assert_eq!(
                problem("min_hub_version", |v| v["min_hub_version"] = json!(bad)),
                Problem::Version,
                "{bad}"
            );
        }
    }

    #[test]
    fn rejects_a_display_version_that_is_empty_too_long_or_has_controls() {
        for bad in [
            String::new(),
            "x".repeat(129),
            "1.0\n2".to_owned(),
            "1.0\u{202e}2".to_owned(),
            "1.0\u{2028}".to_owned(),
        ] {
            assert_eq!(
                problem("version", |v| v["version"] = json!(bad)),
                Problem::Text
            );
        }
    }

    #[test]
    fn rejects_an_expiry_not_after_the_issue_time() {
        assert_eq!(
            problem("expires_at", |v| v["expires_at"] = v["issued_at"].clone()),
            Problem::OutOfRange
        );
    }

    #[test]
    fn positions_compare_epoch_first() {
        let p = |epoch, sequence| Position { epoch, sequence };
        assert!(p(2, 1) > p(1, 99));
        assert!(p(1, 4) > p(1, 3));
    }

    #[test]
    fn hub_versions_compare_numerically() {
        let v = |s: &str| HubVersion::parse(s).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
    }
}
