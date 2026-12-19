//! BLAKE3 digests as the documents write them: 64 lowercase hex digits.

use std::fmt;

/// A 32-byte BLAKE3 digest.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Blake3Digest([u8; 32]);

impl Blake3Digest {
    /// Parses exactly 64 lowercase hex digits, the only spelling the documents allow.
    pub fn parse_hex(hex: &str) -> Option<Self> {
        decode_hex::<32>(hex, false).map(Self)
    }

    /// The digest's bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for Blake3Digest {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Display for Blake3Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Blake3Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blake3Digest({self})")
    }
}

/// Decodes exactly `2 * N` hex digits of one case only.
pub(crate) fn decode_hex<const N: usize>(hex: &str, upper: bool) -> Option<[u8; N]> {
    let digits = hex.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let value = |d: u8| match d {
        b'0'..=b'9' => Some(d - b'0'),
        b'a'..=b'f' if !upper => Some(d - b'a' + 10),
        b'A'..=b'F' if upper => Some(d - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    for (byte, pair) in out.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = value(pair[0])? << 4 | value(pair[1])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_lowercase_hex() {
        let hex = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
        let digest = Blake3Digest::parse_hex(hex).unwrap();
        assert_eq!(digest.as_bytes()[..2], [0xaf, 0x13]);
        assert_eq!(digest.to_string(), hex);
    }

    #[test]
    fn refuses_other_spellings() {
        let hex = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
        assert!(Blake3Digest::parse_hex(&hex.to_uppercase()).is_none());
        assert!(Blake3Digest::parse_hex(&hex[..62]).is_none());
        assert!(Blake3Digest::parse_hex(&format!("{hex}00")).is_none());
        assert!(Blake3Digest::parse_hex(&hex.replace('a', "g")).is_none());
        assert!(Blake3Digest::parse_hex(&format!("+{}", &hex[1..])).is_none());
    }
}
