//! The key that signs launch passes. It isn't part of the hub's trust chain:
//! the ceremony makes it because the same person stores it in the same vault.
//! The file is two lines, ready for the service that signs with it.

use ct_codecs::{Base64UrlSafeNoPadding, Decoder, Encoder};
use ed25519_compact::{KeyPair, PublicKey, Seed};
use zeroize::Zeroizing;

use crate::Error;
use crate::secret::random;
use crate::store::Extra;

/// Everything before the seed in an unencrypted Ed25519 PKCS#8 file (RFC 8410).
const PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

pub struct LaunchKey {
    kid: String,
    /// The two lines to store.
    file: Zeroizing<String>,
    public: String,
}

impl std::fmt::Debug for LaunchKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LaunchKey({})", self.kid)
    }
}

fn bad(why: impl std::fmt::Display) -> Error {
    Error::Key(format!("the launch pass key: {why}"))
}

/// Its name goes into signed passes and an item's title, so it stays plain.
pub fn check_kid(kid: &str) -> Result<(), Error> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if kid.is_empty() || kid.len() > 32 || !kid.bytes().all(plain) {
        return Err(Error::Options(
            "a launch key's name is up to 32 lower-case letters, digits and hyphens".into(),
        ));
    }
    Ok(())
}

/// Checks that `kid` and `public` can name a launch key: its name, and the 32
/// bytes of an Ed25519 public key in base64url, as the ceremony prints them.
pub fn check_public(kid: &str, public: &str) -> Result<(), Error> {
    check_kid(kid)?;
    let bytes = Base64UrlSafeNoPadding::decode_to_vec(public, None).map_err(bad)?;
    // Only its length is checked by `from_slice`.
    PublicKey::from_slice(&bytes)
        .and_then(|key| key.validate())
        .map_err(|e| bad(format_args!("the public key: {e}")))
}

impl LaunchKey {
    pub fn make(kid: &str) -> Result<Self, Error> {
        check_kid(kid)?;
        let seed = random::<32>()?;
        let der = Zeroizing::new([&PKCS8_PREFIX[..], &seed[..]].concat());
        let value = Base64UrlSafeNoPadding::encode_to_string(&der[..])
            .map(Zeroizing::new)
            .map_err(bad)?;
        let file = Zeroizing::new(format!(
            "LAUNCH_PASS_KID={kid}\nLAUNCH_PASS_PKCS8={}\n",
            value.as_str()
        ));
        let public = KeyPair::from_seed(Seed::new(*seed)).pk;
        Ok(Self {
            kid: kid.into(),
            file,
            public: Base64UrlSafeNoPadding::encode_to_string(public.as_ref()).map_err(bad)?,
        })
    }
}

impl Extra for LaunchKey {
    fn title(&self) -> String {
        format!("BuildMed launch pass key {}", self.kid)
    }

    fn note(&self) -> &'static str {
        "Signs launch passes. Not encrypted: \"key file\" is the whole secret."
    }

    fn file(&self) -> &str {
        &self.file
    }

    fn public_file(&self) -> String {
        format!("{}.public.json", self.kid)
    }

    /// The line the service publishes for checking passes.
    fn public_line(&self) -> String {
        format!(
            "{{\"kid\":\"{}\",\"public_key\":\"{}\"}}\n",
            self.kid, self.public
        )
    }

    /// Checks that `stored` is this key's file, exactly, and that the key in
    /// it signs a message the public line verifies.
    fn prove(&self, stored: &str) -> Result<(), Error> {
        let value = stored
            .strip_prefix(&format!("LAUNCH_PASS_KID={}\nLAUNCH_PASS_PKCS8=", self.kid))
            .and_then(|rest| rest.strip_suffix('\n'))
            .ok_or_else(|| bad("the stored file isn't the two expected lines"))?;
        let der = Base64UrlSafeNoPadding::decode_to_vec(value, None)
            .map(Zeroizing::new)
            .map_err(bad)?;
        let seed = der
            .strip_prefix(&PKCS8_PREFIX[..])
            .and_then(|seed| Seed::from_slice(seed).ok())
            .ok_or_else(|| bad("the stored value isn't an Ed25519 PKCS#8 key"))?;
        let message = random::<32>()?;
        let signature = KeyPair::from_seed(seed).sk.sign(&message[..], None);
        let public = Base64UrlSafeNoPadding::decode_to_vec(&self.public, None).map_err(bad)?;
        PublicKey::from_slice(&public)
            .and_then(|public| public.verify(&message[..], &signature))
            .map_err(|_| bad("the stored key doesn't match the public line"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_and_the_public_line_have_the_agreed_form() {
        let key = LaunchKey::make("launch-test").unwrap();
        let lines: Vec<&str> = key.file.split('\n').collect();
        assert_eq!(lines.len(), 3, "two lines, each ending in a line break");
        assert_eq!(lines[0], "LAUNCH_PASS_KID=launch-test");
        assert_eq!(lines[2], "");
        let value = lines[1].strip_prefix("LAUNCH_PASS_PKCS8=").unwrap();
        assert_eq!(value.len(), 64);
        assert!(key.file.is_ascii() && !key.file.contains(['\r', '"', ' ']));
        let der = Base64UrlSafeNoPadding::decode_to_vec(value, None).unwrap();
        assert_eq!(der.len(), 48);
        let public: serde_json::Value = serde_json::from_str(&key.public_line()).unwrap();
        assert_eq!(public["kid"], "launch-test");
        assert_eq!(public["public_key"].as_str().unwrap().len(), 43);
        key.prove(&key.file).unwrap();
    }

    /// RFC 8032, section 7.1, test 1: a fixed seed and its public key.
    #[test]
    fn it_agrees_with_the_rfc_test_vector() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let seed = hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let public = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let encode = |b: &[u8]| Base64UrlSafeNoPadding::encode_to_string(b).unwrap();
        let key = LaunchKey {
            kid: "k".into(),
            file: Zeroizing::new(String::new()),
            public: encode(&public),
        };
        let der = [&PKCS8_PREFIX[..], &seed].concat();
        key.prove(&format!(
            "LAUNCH_PASS_KID=k\nLAUNCH_PASS_PKCS8={}\n",
            encode(&der)
        ))
        .unwrap();
    }

    #[test]
    fn it_refuses_another_key_or_another_form() {
        let key = LaunchKey::make("launch-test").unwrap();
        check_public(&key.kid, &key.public).unwrap();
        for (kid, public) in [
            ("", key.public.as_str()),
            ("Launch", key.public.as_str()),
            ("launch-a", ""),
            ("launch-a", "AAAA"),
            // Of small order, and no point on the curve at all.
            ("launch-a", &"A".repeat(43)),
            ("launch-a", "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI"),
            ("launch-a", &format!("{}=", key.public)),
        ] {
            assert!(check_public(kid, public).is_err(), "{kid} {public}");
        }
        let other = LaunchKey::make("launch-test").unwrap();
        assert!(key.prove(&other.file).is_err());
        for changed in [
            key.file.trim_end().to_owned(),
            key.file.replace('\n', "\r\n"),
            format!("{}\n", key.file.as_str()),
            key.file.replace("launch-test", "launch-tess"),
        ] {
            assert!(key.prove(&changed).is_err());
        }
        for kid in ["", "Launch", "a b", "a\"b", &"a".repeat(33)] {
            assert!(LaunchKey::make(kid).is_err(), "{kid}");
        }
    }
}
