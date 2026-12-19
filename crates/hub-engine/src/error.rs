//! Why a release record or build descriptor was refused.

use serde::de::DeserializeOwned;
use thiserror::Error;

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
}

pub(crate) fn invalid(field: impl Into<String>, problem: impl Into<Problem>) -> DocumentError {
    DocumentError::Invalid {
        field: field.into(),
        problem: problem.into(),
    }
}

/// Reads one schema-versioned JSON document: the size limit first, then the
/// schema version on its own, then the full shape with unknown and duplicate
/// fields refused.
pub(crate) fn parse_json<T: DeserializeOwned>(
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
    #[derive(serde::Deserialize)]
    struct Probe {
        schema: u64,
    }
    let probe: Probe = serde_json::from_slice(bytes).map_err(malformed)?;
    if probe.schema != schema {
        return Err(DocumentError::UnknownSchema(probe.schema));
    }
    serde_json::from_slice(bytes).map_err(malformed)
}

fn malformed(err: serde_json::Error) -> DocumentError {
    DocumentError::Malformed(err.to_string())
}

/// Text shown to people: 1 to `max` characters, with no control, bidi or other invisible characters.
pub(crate) fn check_text(field: &str, text: &str, max: usize) -> Result<(), DocumentError> {
    let len = text.chars().count();
    if len == 0 || len > max || text.chars().any(is_invisible) {
        return Err(invalid(field, Problem::Text));
    }
    Ok(())
}
