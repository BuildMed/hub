//! Minisign signatures, pinned to pre-hashed Ed25519 (`ED`), over the exact bytes
//! of a document, with the document's purpose as the signed trusted comment
//! (ADR 0003, "Minisign format"; ADR 0005).

use thiserror::Error;

use crate::record::KeyId;

/// The largest signature file the hub reads, in bytes: two blocks with
/// short comments fit many times over.
pub const MAX_SIGNATURE_FILE_LEN: usize = 4096;

/// What a signature is for. Its trusted comment must be exactly
/// [`Purpose::trusted_comment`], so a signature for one kind of document can't
/// be replayed as another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Root metadata (ADR 0005, "Root metadata").
    Root,
    /// A release key's authorisation.
    KeyAuth,
    /// A release record (ADR 0002).
    Release,
}

impl Purpose {
    /// The exact trusted comment a signature for this purpose carries.
    pub fn trusted_comment(self) -> &'static str {
        match self {
            Self::Root => "buildmed-hub/root/1",
            Self::KeyAuth => "buildmed-hub/key-auth/1",
            Self::Release => "buildmed-hub/release/1",
        }
    }
}

/// Why a signature or key was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SigError {
    #[error("not a minisign key or signature in the expected encoding")]
    Encoding,
    #[error("not a pre-hashed Ed25519 minisign key or signature")]
    Algorithm,
    #[error("signed by another key")]
    WrongKey,
    #[error("the signature doesn't match the bytes")]
    Invalid,
    #[error("the signature's trusted comment doesn't declare the expected purpose")]
    Purpose,
}

/// A minisign Ed25519 public key, written as the second line of a `.pub` file.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    key_id: KeyId,
    bytes: [u8; 32],
    encoded: String,
    inner: minisign_verify::PublicKey,
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PublicKey({})", self.key_id)
    }
}

impl PublicKey {
    /// Parses canonical base64 of `Ed`, the 8-byte key number and the 32-byte key.
    pub fn parse(base64: &str) -> Result<Self, SigError> {
        let bin = decode_base64(base64).ok_or(SigError::Encoding)?;
        if bin.len() != 42 {
            return Err(SigError::Encoding);
        }
        if bin[..2] != *b"Ed" {
            return Err(SigError::Algorithm);
        }
        let mut displayed: [u8; 8] = bin[2..10].try_into().expect("8 bytes");
        displayed.reverse();
        let key_id = KeyId::parse_hex(
            &displayed
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<String>(),
        )
        .expect("16 uppercase hex digits");
        let inner =
            minisign_verify::PublicKey::from_base64(base64).map_err(|_| SigError::Encoding)?;
        Ok(Self {
            key_id,
            bytes: bin[10..42].try_into().expect("32 bytes"),
            encoded: base64.to_owned(),
            inner,
        })
    }

    /// The key ID as minisign displays it.
    pub fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// The 32 bytes of the Ed25519 key itself.
    pub fn key_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    /// The key as it was written.
    pub fn as_str(&self) -> &str {
        &self.encoded
    }
}

/// Verifies a signature file holding exactly one signature over `bytes`, made by
/// `key` for `purpose`.
pub fn verify(
    key: &PublicKey,
    purpose: Purpose,
    bytes: &[u8],
    signature_file: &[u8],
) -> Result<(), SigError> {
    match blocks(signature_file)?.as_slice() {
        [block] => verify_block(key, purpose, bytes, block),
        _ => Err(SigError::Encoding),
    }
}

/// Splits a signature file into its minisign signature blocks: four lines
/// each, every line ending in `\n`, with no carriage returns.
pub(crate) fn blocks(file: &[u8]) -> Result<Vec<&str>, SigError> {
    if file.len() > MAX_SIGNATURE_FILE_LEN {
        return Err(SigError::Encoding);
    }
    let text = std::str::from_utf8(file).map_err(|_| SigError::Encoding)?;
    if text.is_empty() || !text.ends_with('\n') || text.contains('\r') {
        return Err(SigError::Encoding);
    }
    let ends: Vec<usize> = text.match_indices('\n').map(|(i, _)| i + 1).collect();
    if !ends.len().is_multiple_of(4) {
        return Err(SigError::Encoding);
    }
    let mut out = Vec::new();
    let mut start = 0;
    for group in ends.chunks(4) {
        let block = &text[start..group[3]];
        let mut lines = block.lines();
        let ok = lines
            .next()
            .is_some_and(|l| l.starts_with("untrusted comment: "))
            && lines.next().is_some_and(|l| !l.is_empty())
            && lines
                .next()
                .is_some_and(|l| l.starts_with("trusted comment: "))
            && lines.next().is_some_and(|l| !l.is_empty());
        if !ok {
            return Err(SigError::Encoding);
        }
        out.push(block);
        start = group[3];
    }
    Ok(out)
}

/// Verifies one signature block.
pub(crate) fn verify_block(
    key: &PublicKey,
    purpose: Purpose,
    bytes: &[u8],
    block: &str,
) -> Result<(), SigError> {
    use minisign_verify::Error as E;
    let signature = minisign_verify::Signature::decode(block).map_err(|e| match e {
        E::UnsupportedAlgorithm => SigError::Algorithm,
        _ => SigError::Encoding,
    })?;
    key.inner
        .verify(bytes, &signature, false)
        .map_err(|e| match e {
            E::UnexpectedAlgorithm => SigError::Algorithm,
            E::UnexpectedKeyId => SigError::WrongKey,
            E::InvalidSignature => SigError::Invalid,
            _ => SigError::Encoding,
        })?;
    if signature.trusted_comment() != purpose.trusted_comment() {
        return Err(SigError::Purpose);
    }
    Ok(())
}

/// Decodes canonical, padded, standard-alphabet base64: decoding then
/// re-encoding gives back the same text.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    if digits.is_empty() || !digits.len().is_multiple_of(4) {
        return None;
    }
    let value = |d: u8| -> Option<u32> {
        Some(match d {
            b'A'..=b'Z' => d - b'A',
            b'a'..=b'z' => d - b'a' + 26,
            b'0'..=b'9' => d - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let quads = digits.len() / 4;
    let mut out = Vec::with_capacity(quads * 3);
    for (i, quad) in digits.chunks(4).enumerate() {
        let pad = quad.iter().rev().take_while(|&&d| d == b'=').count();
        if pad > 2 || (pad > 0 && i + 1 != quads) {
            return None;
        }
        let mut n = 0u32;
        for &d in &quad[..4 - pad] {
            n = n << 6 | value(d)?;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        // Canonical: the bits a padded quad leaves unused must be zero.
        if (pad == 1 && bytes[2] != 0) || (pad == 2 && bytes[1] != 0) {
            return None;
        }
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::decode_base64;

    #[test]
    fn base64_is_canonical_only() {
        assert_eq!(decode_base64("TWFu").unwrap(), b"Man");
        assert_eq!(decode_base64("TWE=").unwrap(), b"Ma");
        assert_eq!(decode_base64("TQ==").unwrap(), b"M");
        assert!(decode_base64("TWF=").is_none());
        assert!(decode_base64("TR==").is_none());
        assert!(decode_base64("TQ==TWFu").is_none());
        assert!(decode_base64("TQ").is_none());
        assert!(decode_base64("T===").is_none());
        assert!(decode_base64("TW-u").is_none());
    }
}
