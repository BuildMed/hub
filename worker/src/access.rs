//! Tester keys: their format, the name of their Workers KV entry, and what that entry says.
//!
//! A tester key is `bmhub_tk_` followed by 43 base64url characters (32 random bytes). KV never holds a key: the
//! entry for a key is named `tk:` plus the lowercase hex SHA-256 of the whole key, so reading KV, or a log of KV
//! names, doesn't reveal any key. Keys are 256 random bits, so a plain hash is enough (no salt or slow hash).
//! The entry's value is `active` or `revoked`; the tester's label and dates live in the entry's KV metadata,
//! which this Worker never reads. `worker/scripts/tester-keys.py` creates and revokes entries.

use sha2::{Digest, Sha256};

/// Every tester key starts with this. The repo's guard refuses commits that contain one (`scripts/guard.sh`).
pub const KEY_PREFIX: &str = "bmhub_tk_";
/// Base64url characters after the prefix: 32 random bytes, unpadded.
pub const KEY_SECRET_LEN: usize = 43;
/// Prefix of a key's KV entry name.
pub const KV_NAME_PREFIX: &str = "tk:";

/// A syntactically valid tester key, taken from an `Authorization` header. Never logged or displayed.
pub struct TesterKey<'a>(&'a str);

pub fn bearer(header: Option<&str>) -> Option<&str> {
    let (scheme, credentials) = header?.trim_matches([' ', '\t']).split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| credentials.trim_start_matches(' '))
}

impl<'a> TesterKey<'a> {
    /// Reads `Authorization: Bearer <key>`. Returns `None` when the header is absent or the key is malformed,
    /// so a bad request costs no KV read.
    pub fn from_authorization(header: Option<&'a str>) -> Option<Self> {
        Self::parse(bearer(header)?)
    }

    pub fn parse(key: &'a str) -> Option<Self> {
        let secret = key.strip_prefix(KEY_PREFIX)?;
        let valid = secret.len() == KEY_SECRET_LEN
            && secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then_some(Self(key))
    }

    /// The KV entry name for this key: `tk:<hex SHA-256 of the key>`.
    pub fn kv_name(&self) -> String {
        let digest = Sha256::digest(self.0.as_bytes());
        let mut name = String::with_capacity(KV_NAME_PREFIX.len() + 64);
        name.push_str(KV_NAME_PREFIX);
        for byte in digest {
            name.push(char::from(HEX[usize::from(byte >> 4)]));
            name.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        name
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// What a key's KV entry says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStatus {
    /// No entry: the key was never issued.
    Unknown,
    Active,
    Revoked,
    /// The entry holds something else. Access is refused (fail closed).
    Unreadable,
}

impl KeyStatus {
    pub fn from_entry(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            None => Self::Unknown,
            Some("active") => Self::Active,
            Some("revoked") => Self::Revoked,
            Some(_) => Self::Unreadable,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A well-formed fake key, assembled at run time so no file holds a whole one (as scripts/test-hooks.sh does).
    pub(crate) fn fake_key(fill: char) -> String {
        format!(
            "{}{}",
            ["bmhub", "_tk_"].concat(),
            fill.to_string().repeat(KEY_SECRET_LEN)
        )
    }

    #[test]
    fn reads_a_bearer_key() {
        let key = fake_key('a');
        let header = format!("Bearer {key}");
        assert!(TesterKey::from_authorization(Some(&header)).is_some());
        let lower = format!("bearer   {key}  ");
        assert!(TesterKey::from_authorization(Some(&lower)).is_some());
    }

    #[test]
    fn refuses_malformed_headers() {
        let key = fake_key('a');
        for header in [
            String::new(),
            key.clone(),
            format!("Basic {key}"),
            format!("Bearer {key}x"),
            format!("Bearer {}", &key[..key.len() - 1]),
            format!("Bearer {}", key.replace("bmhub_tk_", "bmhub_xx_")),
            format!("Bearer {}", key.replacen('a', "+", 1)),
            format!("Bearer {}", key.replacen('a', "é", 1)),
        ] {
            assert!(
                TesterKey::from_authorization(Some(&header)).is_none(),
                "{header:?}"
            );
        }
        assert!(TesterKey::from_authorization(None).is_none());
    }

    #[test]
    fn kv_name_is_the_hex_sha256_of_the_key() {
        let key = fake_key('A');
        let name = TesterKey::parse(&key).unwrap().kv_name();
        assert_eq!(name.len(), 3 + 64);
        assert!(name.starts_with("tk:"));
        assert!(!name.contains(&key[9..]));
        // Pinned against Python's hashlib, which worker/scripts/tester-keys.py uses.
        assert_eq!(
            TesterKey("abc").kv_name(),
            "tk:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn entry_status() {
        assert_eq!(KeyStatus::from_entry(None), KeyStatus::Unknown);
        assert_eq!(KeyStatus::from_entry(Some("active")), KeyStatus::Active);
        assert_eq!(KeyStatus::from_entry(Some("active\n")), KeyStatus::Active);
        assert_eq!(KeyStatus::from_entry(Some("revoked")), KeyStatus::Revoked);
        assert_eq!(KeyStatus::from_entry(Some("")), KeyStatus::Unreadable);
        assert_eq!(KeyStatus::from_entry(Some("Active")), KeyStatus::Unreadable);
    }
}
