//! Why a release record or build descriptor was refused.

use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::id::IdError;
use crate::path::{PathError, is_invisible};

/// A document that failed a check. Nothing from it may be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DocumentError {
    #[error("the document is {len} bytes; the limit is {max}")]
    TooLarge { len: usize, max: usize },
    #[error("schema version {0} is not one this hub reads")]
    UnknownSchema(u64),
    #[error("the document is not the expected JSON: {0}")]
    Malformed(String),
    #[error("`{field}`: {problem}")]
    Invalid { field: String, problem: Problem },
}

/// What is wrong with one field.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Problem {
    #[error(transparent)]
    Path(#[from] PathError),
    #[error(transparent)]
    Id(#[from] IdError),
    #[error("not a BLAKE3 digest in 64 lowercase hex digits")]
    Digest,
    #[error("not a minisign key ID in 16 uppercase hex digits")]
    KeyId,
    #[error("not a version in the form MAJOR.MINOR.PATCH")]
    Version,
    #[error("empty, too long, or holding a control or invisible character")]
    Text,
    #[error("out of range")]
    OutOfRange,
    #[error("the chunk lengths add up to {chunks}, not the file's {file}")]
    LengthMismatch { file: u64, chunks: u64 },
    #[error("a raw chunk's encoded length must equal its length")]
    RawLength,
    #[error("a zstd chunk's encoded length must be from 1 to its length")]
    ZstdLength,
    #[error("`size-only` is not allowed on this file")]
    SizeOnlyNotAllowed,
    #[error("collides with `{0}` after case folding and Unicode normalisation")]
    Collision(String),
    #[error("the same chunk digest appears with a different length or encoding")]
    ChunkMismatch,
    #[error("the descriptor names more files and folders than the limit")]
    TooManyNames,
    #[error("is not marked executable")]
    NotExecutable,
    #[error("is not a file in the descriptor")]
    NotListed,
    #[error("is not a folder in the descriptor")]
    NotAFolder,
    #[error("not a minisign Ed25519 public key in canonical base64")]
    PublicKey,
    #[error("not in strictly ascending order")]
    NotAscending,
    #[error("appears twice")]
    Duplicate,
    #[error("is not a root this hub can use")]
    Root,
    #[error("an empty file's digest must be the BLAKE3 digest of no bytes")]
    EmptyFileDigest,
    #[error("a file of one chunk must have that chunk's digest")]
    OneChunkDigest,
    #[error("is an empty file")]
    EmptyFile,
}

pub(crate) fn invalid(field: impl Into<String>, problem: impl Into<Problem>) -> DocumentError {
    DocumentError::Invalid {
        field: field.into(),
        problem: problem.into(),
    }
}

/// A document whose first field is its schema version.
pub(crate) trait Versioned {
    fn schema(&self) -> u64;
}

/// Reads one schema-versioned JSON document: the size limit first, then the
/// full shape in one pass, with unknown and duplicate fields refused and the
/// wire shape pinned (`strict`), then the schema version. Only when the full
/// shape fails is the schema read on its own, so a newer document is reported
/// as a newer schema rather than as malformed (#50).
pub(crate) fn parse_json<T: DeserializeOwned + Versioned>(
    bytes: &[u8],
    max: usize,
    schema: u64,
) -> Result<T, DocumentError> {
    if bytes.len() > max {
        return Err(DocumentError::TooLarge {
            len: bytes.len(),
            max,
        });
    }
    match crate::strict::from_slice::<T>(bytes) {
        Ok(doc) if doc.schema() == schema => Ok(doc),
        Ok(doc) => Err(DocumentError::UnknownSchema(doc.schema())),
        Err(err) => {
            #[derive(serde::Deserialize)]
            struct Probe {
                schema: u64,
            }
            match serde_json::from_slice::<Probe>(bytes) {
                Ok(probe) if probe.schema != schema => {
                    Err(DocumentError::UnknownSchema(probe.schema))
                }
                _ => Err(malformed(err)),
            }
        }
    }
}

fn malformed(err: serde_json::Error) -> DocumentError {
    DocumentError::Malformed(err.to_string())
}

/// Text shown to people: 1 to `max` characters, with no control, bidi or other invisible characters.
pub(crate) fn check_text(field: &str, text: &str, max: usize) -> Result<(), DocumentError> {
    if text.is_empty() {
        return Err(invalid(field, Problem::Text));
    }
    check_argument(field, text, max)
}

/// A launch argument: as [`check_text`], but it may be empty, so a product
/// can be passed a deliberately empty argument (#50).
pub(crate) fn check_argument(field: &str, text: &str, max: usize) -> Result<(), DocumentError> {
    if text.chars().count() > max || text.chars().any(is_invisible) {
        return Err(invalid(field, Problem::Text));
    }
    Ok(())
}
